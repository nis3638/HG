//! 视频下载引擎：播放地址 → m3u8 → AES-128-CBC 解密分片 → ffmpeg 转 mp4。
//!
//! # 链路（已实测）
//!
//! `api_play` 返回的 `streams.main` 是**单码率** m3u8（不是 master playlist），
//! 里面是 `#EXT-X-KEY:METHOD=AES-128,URI="...crypt.key",IV=0x<32位hex>` + 一串 `.ts`
//! 分片（单片约 2MB，单集约 165 片）。拉 m3u8 / key / 分片都必须带当前线路的
//! `Referer`，这一步由 [`crate::net::fetch_bytes`] 统一处理，本模块不自己发 HTTP。
//!
//! # 设计要点
//!
//! * **全局只跑 1 个任务**：并发下载会和播放抢带宽，把播放拖成转圈。
//! * **内存可控**：分片逐个下载、解密、追加写盘，峰值只有单片大小
//!   （另有 [`MAX_SEGMENTS`] / [`MAX_SEGMENT_BYTES`] 两个硬上限兜底）。
//! * **不会卡在 running**：`run_job` 把所有 `?` 错误统一收口成 failed + error 字符串。
//! * **不阻塞 async 运行时**：所有写盘与 ffmpeg 都走 `spawn_blocking`。

use crate::net::{base, edge, fetch_bytes};
use crate::network_policy::parse_target;
use crate::session::SessionStore;
use aes::cipher::{BlockDecrypt, KeyInit};
use aes::Aes128;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tauri::path::BaseDirectory;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

/* ───────────────────────── 常量 ───────────────────────── */

/// 进度事件名：每完成一片发一次，任务结束再发一次。
pub const EVENT_PROGRESS: &str = "download://progress";
/// 单任务最多分片数，防止恶意/异常 playlist 把盘写满。
pub const MAX_SEGMENTS: usize = 2000;
/// 单片上限 32MB，防止单个巨大响应把内存打爆。
pub const MAX_SEGMENT_BYTES: usize = 32 * 1024 * 1024;
/// 下载根目录名（在系统下载目录下）。
pub const ROOT_DIR: &str = "HGhub";
/// 临时分片目录名（在下载根目录下）。
const PARTIAL_DIR: &str = ".partial";
/// 自定义下载目录配置文件（在 app_data_dir 下），内容 `{"root":"/abs/path"}`。
const DIR_CONFIG_FILE: &str = "download_dir.json";

/// 全局任务表 + 取消标记 + 「是否已有任务在跑」。
struct Jobs {
    /// 按入队顺序保存的任务；前端直接按这个顺序展示。
    items: Vec<DownloadJob>,
    /// 已请求取消的任务 id（运行中的任务每片之间检查）。
    canceled: Vec<String>,
    /// 是否已有任务在运行（全局只允许 1 个）。
    running: bool,
}

static JOBS: Lazy<Mutex<Jobs>> = Lazy::new(|| {
    Mutex::new(Jobs {
        items: Vec::new(),
        canceled: Vec::new(),
        running: false,
    })
});

/// ffmpeg 探测结果缓存：`None` 表示还没探测过，`Some(None)` 表示探测过但不可用。
static FFMPEG: Lazy<Mutex<Option<Option<PathBuf>>>> = Lazy::new(|| Mutex::new(None));

/// 用户自定义的下载根目录（`None` = 用默认 `<系统下载目录>/HGhub`）。
///
/// 启动时由 [`bind`] 从 `<app_data_dir>/download_dir.json` 读回，
/// 之后由 `download_dir_set` 改写。读用 `RwLock`：下载开始时要频繁取当前根。
static CUSTOM_ROOT: Lazy<RwLock<Option<PathBuf>>> = Lazy::new(|| RwLock::new(None));

/// 自定义根配置文件的绝对路径（`bind` 时确定，便于落盘；测试里可单独指定）。
static DIR_CONFIG: Lazy<RwLock<Option<PathBuf>>> = Lazy::new(|| RwLock::new(None));

/// 临时文件序号，保证并发（理论上不会并发）时文件名不撞。
static PARTIAL_SEQ: AtomicU64 = AtomicU64::new(0);

/* ───────────────────────── 数据结构 ───────────────────────── */

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DownloadJob {
    /// 稳定 id：`"{video_id}-{ep}"`。
    pub id: String,
    pub video_id: i64,
    pub ep: u32,
    pub title: String,
    /// `queued` | `running` | `done` | `failed` | `canceled`
    pub status: String,
    /// 已下载字节。
    pub received: u64,
    /// 估算总字节（按分片累加）。
    pub total: u64,
    pub segments_done: u32,
    pub segments_total: u32,
    /// 完成后绝对路径。
    pub file: Option<String>,
    pub error: Option<String>,
    /// 这个任务实际使用的下载根目录（入队时快照）。
    ///
    /// 记录在任务上而不是每次现取 `root_dir()`：用户在任务排队期间改了下载目录，
    /// 已经在跑的任务仍然往原来的根里写，不会出现「临时分片在一处、成品在另一处」，
    /// 也不会中途换盘。改目录只对**之后新开始**的任务生效。
    pub root: Option<String>,
}

impl DownloadJob {
    fn new(id: String, video_id: i64, ep: u32, title: String) -> Self {
        Self {
            id,
            video_id,
            ep,
            title,
            status: "queued".into(),
            received: 0,
            total: 0,
            segments_done: 0,
            segments_total: 0,
            file: None,
            error: None,
            root: None,
        }
    }

    /// 转成事件用的 JSON（与列表项同构，前端可共用一套渲染）。
    fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// m3u8 里的一条 `#EXT-X-KEY`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HlsKey {
    /// 加密方式，`NONE` 表示明文。
    pub method: String,
    /// key 地址（已按 m3u8 自身地址解析成绝对地址）。
    pub uri: Option<String>,
    /// 显式 IV（16 字节）；为 None 时按 HLS 规范用 media sequence 推导。
    pub iv: Option<[u8; 16]>,
}

/// 解析后的播放列表。
#[derive(Clone, Debug, Default)]
pub struct HlsPlaylist {
    /// 第一个 `#EXT-X-KEY`（本站单码率单 key，够用）。
    pub key: Option<HlsKey>,
    /// 分片绝对地址，按顺序。
    pub segments: Vec<String>,
    /// `#EXT-X-MEDIA-SEQUENCE`，缺省 0。
    pub media_sequence: u64,
}

/* ───────────────────────── 纯函数：解析 / 净化 ───────────────────────── */

/// 解析十六进制 IV（允许 `0x` 前缀），必须正好 16 字节。
pub fn parse_iv_hex(raw: &str) -> Option<[u8; 16]> {
    let hex = raw.trim();
    let hex = hex
        .strip_prefix("0x")
        .or_else(|| hex.strip_prefix("0X"))
        .unwrap_or(hex);
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut iv = [0u8; 16];
    for (i, chunk) in hex.as_bytes().chunks(2).enumerate() {
        let s = std::str::from_utf8(chunk).ok()?;
        iv[i] = u8::from_str_radix(s, 16).ok()?;
    }
    Some(iv)
}

/// 按属性列表格式（`KEY=VALUE,KEY="VA,LUE"`）切分 `#EXT-X-*` 后的属性串。
fn split_attributes(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = raw;
    loop {
        let Some(eq) = rest.find('=') else { break };
        let name = rest[..eq].trim().to_ascii_uppercase();
        rest = &rest[eq + 1..];
        let value = if let Some(stripped) = rest.strip_prefix('"') {
            // 引号内的逗号不算分隔符
            match stripped.find('"') {
                Some(end) => {
                    let v = stripped[..end].to_string();
                    rest = &stripped[end + 1..];
                    v
                }
                None => {
                    let v = stripped.to_string();
                    rest = "";
                    v
                }
            }
        } else {
            match rest.find(',') {
                Some(end) => {
                    let v = rest[..end].trim().to_string();
                    rest = &rest[end..];
                    v
                }
                None => {
                    let v = rest.trim().to_string();
                    rest = "";
                    v
                }
            }
        };
        out.push((name, value));
        if let Some(next) = rest.strip_prefix(',') {
            rest = next;
        } else if rest.is_empty() {
            break;
        } else {
            // 属性之间没有逗号，说明格式异常，停止解析避免死循环
            break;
        }
    }
    out
}

/// 解析 `#EXT-X-MEDIA-SEQUENCE:<n>` 的值。
fn parse_media_sequence(line: &str) -> Option<u64> {
    line.split_once(':')?.1.trim().split(',').next()?.trim().parse().ok()
}

/// 按 m3u8 自身地址把 URI 解析成绝对地址；相对地址也接受（交给 reqwest 之前会再校验）。
fn resolve_uri(playlist_url: &str, uri: &str) -> String {
    let uri = uri.trim();
    if uri.starts_with("https://") || uri.starts_with("http://") {
        return uri.to_string();
    }
    url::Url::parse(playlist_url)
        .ok()
        .and_then(|b| b.join(uri).ok())
        .map(|u| u.to_string())
        .unwrap_or_else(|| uri.to_string())
}

/// 解析单码率 m3u8：取第一条 `#EXT-X-KEY` 与全部分片地址。
pub fn parse_m3u8(playlist_url: &str, text: &str) -> Result<HlsPlaylist, String> {
    let mut out = HlsPlaylist::default();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(attrs) = line.strip_prefix("#EXT-X-KEY:") {
            let mut method = String::new();
            let mut uri = None;
            let mut iv = None;
            for (name, value) in split_attributes(attrs) {
                match name.as_str() {
                    "METHOD" => method = value.trim().to_ascii_uppercase(),
                    "URI" => uri = Some(resolve_uri(playlist_url, &value)),
                    "IV" => iv = parse_iv_hex(&value),
                    _ => {}
                }
            }
            let key = HlsKey {
                method,
                uri,
                iv,
            };
            // METHOD=NONE 代表明文；本站是单 key，只认第一条有效 key
            if out.key.is_none() {
                out.key = Some(key);
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            if let Some(seq) = parse_media_sequence(&format!("#EXT-X-MEDIA-SEQUENCE:{rest}")) {
                out.media_sequence = seq;
            }
        } else if !line.starts_with('#') {
            out.segments.push(resolve_uri(playlist_url, line));
        }
    }
    if out.segments.is_empty() {
        return Err("播放列表里没有分片".into());
    }
    Ok(out)
}

/// 第 `index` 片（相对 playlist 起点）的 IV。
///
/// HLS 规范：没有显式 IV 时，用分片的 media sequence 号作为 IV 的高 64 位、
/// 低 64 位补零（大端）。这样分片之间不会共用同一段 keystream。
pub fn segment_iv(key: &HlsKey, media_sequence: u64, index: usize) -> [u8; 16] {
    if let Some(iv) = key.iv {
        return iv;
    }
    let mut iv = [0u8; 16];
    let seq = media_sequence.saturating_add(index as u64);
    iv[8..].copy_from_slice(&seq.to_be_bytes());
    iv
}

/// 文件名净化：把路径分隔符与 Windows 非法字符换成 `_`，去掉首尾空白与点。
///
/// * `../../etc/passwd` → `_.._.._etc_passwd`（不再含任何分隔符）
/// * `a/b:c*?` → `a_b_c__`
/// * 全空 / 全是点 → 由调用方兜底成「视频<id>」
pub fn sanitize_filename(raw: &str) -> String {
    // 控制字符、路径分隔符、非法字符统一成下划线
    let replaced: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    // 去掉首尾空白和点（避免生成隐藏文件 / Windows 不接受的名字）
    let trimmed = replaced.trim_matches(|c: char| c.is_whitespace() || c == '.');
    // 个别平台对超长名字不友好，按字符截断
    trimmed.chars().take(80).collect()
}

/// 剧名 → 安全的目录名；空则用「视频<id>」。
/// 剧名目录名。带 video_id 后缀：上游同名剧很常见，只用剧名会让两部剧的
/// `第1集.mp4` 落到同一路径静默互相覆盖。
pub fn safe_dir_name(title: &str, video_id: i64) -> String {
    let name = sanitize_filename(title);
    if name.is_empty() {
        format!("视频{video_id}")
    } else {
        // 名字本身已截断到 80 字符，加后缀仍在多数文件系统的 255 字节限制内
        format!("{name} ({video_id})")
    }
}

/// 第 `ep` 集的输出文件名。
pub fn episode_filename(ep: u32, ext: &str) -> String {
    format!("第{ep}集.{ext}")
}

/* ───────────────────────── AES-128-CBC ───────────────────────── */

/// 把 16 字节 key 校验后转成 AES-128 分组密码。
fn aes128_from_key(key: &[u8]) -> Result<Aes128, String> {
    if key.len() != 16 {
        return Err(format!("密钥长度应为 16 字节，实际 {}", key.len()));
    }
    Aes128::new_from_slice(key).map_err(|_| "密钥无效".to_string())
}

/// AES-128-CBC 解密（PKCS#7 去填充）。
///
/// ts 分片是完整加密块，正常情况都能去填充；万一填充字节不合法（个别 CDN
/// 会补零），仍然返回解密后的内容而不是整体失败，只要首字节像 TS 就行。
pub fn decrypt_segment(key: &[u8], iv: &[u8; 16], data: &[u8]) -> Result<Vec<u8>, String> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    if data.len() % 16 != 0 {
        return Err(format!("密文长度不是 16 的倍数：{}", data.len()));
    }
    let cipher = aes128_from_key(key)?;
    let mut prev = *iv;
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks(16) {
        let mut ct = [0u8; 16];
        ct.copy_from_slice(chunk);
        let mut block = ct;
        cipher.decrypt_block((&mut block).into());
        for i in 0..16 {
            out.push(block[i] ^ prev[i]);
        }
        prev = ct;
    }
    let pad = *out.last().unwrap_or(&0) as usize;
    if pad > 0 && pad <= 16 && out.len() >= pad && out[out.len() - pad..].iter().all(|&b| b as usize == pad)
    {
        out.truncate(out.len() - pad);
    }
    Ok(out)
}

/* ───────────────────────── ffmpeg 探测 ───────────────────────── */

/// 探测可用 ffmpeg：先 `HGHUB_FFMPEG`，再 PATH 里的 `ffmpeg`。
///
/// 结果缓存到全局，避免每次任务都起子进程。返回绝对/可执行路径。
pub fn probe_ffmpeg() -> Option<PathBuf> {
    {
        let cache = FFMPEG.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = cache.as_ref() {
            return hit.clone();
        }
    }
    let found = find_ffmpeg();
    let mut cache = FFMPEG.lock().unwrap_or_else(|e| e.into_inner());
    *cache = Some(found.clone());
    found
}

/// 实际探测逻辑（不读缓存，便于测试与强制刷新）。
fn find_ffmpeg() -> Option<PathBuf> {
    if let Ok(raw) = std::env::var("HGHUB_FFMPEG") {
        let raw = raw.trim();
        if !raw.is_empty() {
            let path = PathBuf::from(raw);
            if ffmpeg_works(&path) {
                return Some(path);
            }
        }
    }
    let path = PathBuf::from("ffmpeg");
    if ffmpeg_works(&path) {
        return Some(path);
    }
    None
}

/// 跑一次 `ffmpeg -version`，退出码 0 才算可用。
fn ffmpeg_works(program: &Path) -> bool {
    std::process::Command::new(program)
        .arg("-version")
        .stdin(std::process::Stdio::null())
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

/// 当前 ffmpeg 是否可用（列表接口用）。
pub fn ffmpeg_available() -> bool {
    probe_ffmpeg().is_some()
}

/* ───────────────────────── 路径 ───────────────────────── */

/// 启动时读回自定义下载目录（文件不存在 / 内容坏掉就保持默认）。
///
/// 这里不做存在性 / 可写校验：目录可能启动之后才被用户删掉（外接盘拔掉等），
/// 真正的可用性在设置目录时由 [`ensure_writable_dir`] 校验、下载时由写盘报错兜底。
pub fn bind(app_data_dir: &Path) {
    let path = app_data_dir.join(DIR_CONFIG_FILE);
    let loaded = read_custom_root(&path);
    if let Ok(mut cur) = CUSTOM_ROOT.write() {
        *cur = loaded;
    }
    if let Ok(mut file) = DIR_CONFIG.write() {
        *file = Some(path);
    }
}

/// 解析配置文件内容：`{"root":"/abs/path"}`。
///
/// 缺字段 / 空字符串 / 非字符串 / 坏 JSON 一律返回 `None`（= 用默认根），
/// 手改坏了的配置文件不能把下载功能弄瘫。
fn parse_custom_root(text: &str) -> Option<PathBuf> {
    let value: Value = serde_json::from_str(text).ok()?;
    let root = value.get("root")?.as_str()?.trim();
    if root.is_empty() {
        return None;
    }
    Some(PathBuf::from(root))
}

/// 读配置文件里的自定义根（不存在 / 坏掉 → `None`）。
fn read_custom_root(path: &Path) -> Option<PathBuf> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| parse_custom_root(&text))
}

/// 当前生效的自定义根（`None` = 默认）。
fn custom_root() -> Option<PathBuf> {
    CUSTOM_ROOT
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// 把自定义根写到全局（`None` 表示恢复默认）并落盘。
///
/// 先落盘再改内存：写盘失败就不改内存，避免「看起来切了、重启又回去」。
fn store_custom_root(root: Option<PathBuf>) -> Result<(), String> {
    let path = DIR_CONFIG
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(path) = path {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{e}"))?;
        }
        let body = match &root {
            Some(root) => json!({ "root": root.to_string_lossy() }),
            // 恢复默认时写 `{"root":null}`：文件在、但没有自定义根
            None => json!({ "root": Value::Null }),
        };
        std::fs::write(&path, body.to_string()).map_err(|e| format!("保存下载目录失败：{e}"))?;
    }
    if let Ok(mut cur) = CUSTOM_ROOT.write() {
        *cur = root;
    }
    Ok(())
}

/// 校验目标目录可用：不存在就创建、必须是目录、必须能真的写进去。
///
/// 试写一个临时文件再删掉，是为了抓「目录存在但只读」这类只有真写才会暴露的问题
/// （macOS 沙箱、只读挂载的移动硬盘、被系统保护的目录）。
fn ensure_writable_dir(path: &Path) -> Result<(), String> {
    if path.exists() && !path.is_dir() {
        return Err("选择的路径不是文件夹".into());
    }
    std::fs::create_dir_all(path).map_err(|e| format!("无法创建目录：{e}"))?;
    let seq = PARTIAL_SEQ.fetch_add(1, Ordering::Relaxed);
    let probe = path.join(format!(".hghub-write-test-{}-{seq}", std::process::id()));
    let write = std::fs::write(&probe, b"hghub");
    let _ = std::fs::remove_file(&probe);
    match write {
        Ok(_) => Ok(()),
        Err(e) => Err(format!("目录没有写入权限：{e}")),
    }
}

/// 系统默认根：`<系统下载目录>/HGhub`，取不到 Downloads 时退回文档目录。
fn default_root(app: &AppHandle) -> Result<PathBuf, String> {
    if let Ok(dir) = app.path().download_dir() {
        return Ok(dir.join(ROOT_DIR));
    }
    // 极少数桌面环境没有 Downloads（Linux 精简镜像），退回文档目录
    app.path()
        .resolve(ROOT_DIR, BaseDirectory::Document)
        .map_err(|e| format!("找不到下载目录：{e}"))
}

/// 当前生效的下载根目录。
///
/// 优先级：
/// 1. 用户在设置里选的自定义根（**就是用户选的文件夹本身，不再套 `HGhub`**）
/// 2. `<系统下载目录>/HGhub`
/// 3. 文档目录下的 `HGhub`
fn root_dir(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(root) = custom_root() {
        return Ok(root);
    }
    default_root(app)
}

/// 离线可测的路径拼装：`<root>/<剧名>/第<N>集.<ext>`。
///
/// `root` 必须是最终的下载根：默认根已经带 `HGhub` 那一层，自定义根就是用户选的
/// 那个文件夹本身。这里不要再拼 `ROOT_DIR`，否则会多嵌套一层 `HGhub/HGhub/`
/// （或在用户自己选的文件夹下莫名多出一个 HGhub）。
pub fn output_path(root: &Path, title: &str, video_id: i64, ep: u32, ext: &str) -> PathBuf {
    root.join(safe_dir_name(title, video_id))
        .join(episode_filename(ep, ext))
}

/* ───────────────────────── 任务表操作 ───────────────────────── */

/// 只改任务表、不碰网络：完成后返回该任务快照。
fn update_job<F>(id: &str, f: F) -> Option<DownloadJob>
where
    F: FnOnce(&mut DownloadJob),
{
    let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    let job = jobs.items.iter_mut().find(|j| j.id == id)?;
    f(job);
    Some(job.clone())
}

/// 任务是否已被请求取消。
fn is_canceled(id: &str) -> bool {
    JOBS.lock()
        .unwrap_or_else(|e| e.into_inner())
        .canceled
        .iter()
        .any(|c| c == id)
}

/// 退出运行状态并释放「只有 1 个任务」的锁，顺便触发下一个排队任务。
fn finish_running() {
    JOBS.lock().unwrap_or_else(|e| e.into_inner()).running = false;
}

/// 取下一个排队任务并把它标成 running；没有就返回 None。
fn take_next_queued() -> Option<DownloadJob> {
    let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    if jobs.running {
        return None;
    }
    let idx = jobs.items.iter().position(|j| j.status == "queued")?;
    jobs.running = true;
    jobs.items[idx].status = "running".into();
    Some(jobs.items[idx].clone())
}

/// 派发：若当前没任务在跑就启动队首。
fn pump(app: &AppHandle) {
    let Some(job) = take_next_queued() else { return };
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        run_job(handle.clone(), job.id.clone()).await;
        finish_running();
        // 前面的任务结束/取消后，继续推进队列
        pump(&handle);
    });
}

/// 发进度事件（失败不影响下载）。
fn emit_progress(app: &AppHandle, job: &DownloadJob) {
    let _ = app.emit(EVENT_PROGRESS, job.to_value());
}

/* ───────────────────────── Tauri 命令 ───────────────────────── */

/// 入队并返回 job id。同一集重复点击不会重复入队。
#[tauri::command]
pub fn download_start(
    app: AppHandle,
    video_id: i64,
    ep: u32,
    title: String,
) -> Result<String, String> {
    if video_id <= 0 {
        return Err("视频 id 无效".into());
    }
    if ep == 0 {
        return Err("集数无效".into());
    }
    let id = format!("{video_id}-{ep}");
    // 入队时就把根目录钉在任务上：排队期间用户改下载目录也不影响这一单
    let root = root_dir(&app).ok().map(|p| p.to_string_lossy().to_string());
    {
        let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = jobs.items.iter().find(|j| j.id == id) {
            // 已完成/失败的允许重新下载：清掉旧记录再入队
            if matches!(existing.status.as_str(), "queued" | "running") {
                return Ok(id);
            }
            jobs.items.retain(|j| j.id != id);
        }
        jobs.canceled.retain(|c| c != &id);
        let mut job = DownloadJob::new(id.clone(), video_id, ep, title);
        job.root = root;
        jobs.items.push(job);
    }
    pump(&app);
    Ok(id)
}

/// 任务列表 + ffmpeg 是否可用。
#[tauri::command]
pub fn download_list() -> Result<Value, String> {
    let items: Vec<DownloadJob> = JOBS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .items
        .clone();
    Ok(json!({
        "ffmpeg": ffmpeg_available(),
        "items": items,
    }))
}

/// 取消任务：运行中会打标记（分片之间退出），排队中直接置 canceled。
#[tauri::command]
pub fn download_cancel(job_id: String) -> Result<(), String> {
    let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    let job = jobs
        .items
        .iter_mut()
        .find(|j| j.id == job_id)
        .ok_or_else(|| "任务不存在".to_string())?;
    match job.status.as_str() {
        "running" => {
            if !jobs.canceled.contains(&job_id) {
                jobs.canceled.push(job_id.clone());
            }
        }
        "queued" => {
            job.status = "canceled".into();
            job.error = Some("已取消".into());
        }
        _ => return Ok(()),
    }
    Ok(())
}

/// 在系统文件管理器里定位到该任务的文件（文件不在了就打开所在目录）。
#[tauri::command]
pub fn download_open_folder(app: AppHandle, job_id: String) -> Result<(), String> {
    let file = JOBS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .items
        .iter()
        .find(|j| j.id == job_id)
        .and_then(|j| j.file.clone());
    let Some(file) = file else {
        // 记录已被清掉（或任务还没产出文件）：退回打开下载根目录，至少别让按钮点了没反应
        let root = root_dir(&app)?;
        if !root.exists() {
            return Err("下载目录还没有文件".into());
        }
        return app
            .opener()
            .open_path(root.to_string_lossy().to_string(), None::<&str>)
            .map_err(|e| e.to_string());
    };
    let path = PathBuf::from(&file);
    if path.exists() {
        // reveal_item_in_dir 只在桌面端支持；移动端/失败时退回打开所在目录
        if app.opener().reveal_item_in_dir(&path).is_ok() {
            return Ok(());
        }
    }
    let dir = path
        .parent()
        .ok_or_else(|| "文件路径无效".to_string())?
        .to_path_buf();
    if !dir.exists() {
        return Err("文件已被删除".into());
    }
    app.opener()
        .open_path(dir.to_string_lossy().to_string(), None::<&str>)
        .map_err(|e| e.to_string())
}

/// 清掉已完成的记录（不删文件）。
#[tauri::command]
pub fn download_clear_done() -> Result<(), String> {
    let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    jobs.items.retain(|j| j.status != "done");
    Ok(())
}

/* ───────────────────────── 下载目录设置 ───────────────────────── */

/// 当前生效的下载根目录绝对路径。
#[tauri::command]
pub async fn download_dir_get(app: AppHandle) -> Result<String, String> {
    Ok(root_dir(&app)?.to_string_lossy().to_string())
}

/// 设为自定义目录；传 `None` 表示恢复默认（`<系统下载目录>/HGhub`）。
///
/// 返回新的生效路径。只影响**之后新开始**的任务：已在排队/运行的任务各自
/// 记着自己入队时的根（见 [`DownloadJob::root`]），不会换目录。
#[tauri::command]
pub async fn download_dir_set(app: AppHandle, path: Option<String>) -> Result<String, String> {
    let root = match path {
        None => default_root(&app)?,
        Some(raw) => {
            let raw = raw.trim().to_string();
            if raw.is_empty() {
                return Err("目录路径为空".into());
            }
            let picked = PathBuf::from(&raw);
            if !picked.is_absolute() {
                return Err("需要绝对路径".into());
            }
            // 校验（创建 / 是否为目录 / 试写）都可能在慢盘上阻塞，放到阻塞线程池
            tauri::async_runtime::spawn_blocking(move || {
                ensure_writable_dir(&picked).map(|_| picked)
            })
            .await
            .map_err(|e| format!("目录校验任务异常：{e}"))??
        }
    };
    store_custom_root(match path_is_custom(&app, &root) {
        true => Some(root.clone()),
        false => None,
    })?;
    // 统一去掉尾部分隔符：set("/tmp/x/") 与 get() 的结果才不会看起来是两个目录
    Ok(root.to_string_lossy().trim_end_matches(['/', '\\']).to_string())
}

/// 传入的路径是否「自定义」：和默认根相同就当作恢复默认处理，
/// 免得用户特意选了默认目录却写进一个等价的自定义配置。
fn path_is_custom(app: &AppHandle, root: &Path) -> bool {
    default_root(app).map(|d| d != root).unwrap_or(true)
}

/// 弹原生文件夹选择器，返回用户选的绝对路径；取消返回 `None`。
///
/// **只选目录、不落盘**：是否采用由前端拿结果去调 [`download_dir_set`] 决定。
#[tauri::command]
pub async fn download_dir_pick(app: AppHandle) -> Result<Option<String>, String> {
    // blocking_pick_folder 会一直阻塞到用户关掉对话框，绝不能跑在 async worker
    // 线程里（会把运行时的线程占死），必须丢到 spawn_blocking。
    let picked = tauri::async_runtime::spawn_blocking(move || {
        // 默认定位到当前生效的根目录，用户改过一次再打开不会从「最近使用」乱跳
        let mut builder = app.dialog().file();
        if let Ok(current) = root_dir(&app) {
            if current.is_dir() {
                builder = builder.set_directory(current);
            }
        }
        let folder = builder.blocking_pick_folder()?;
        // 桌面端这里基本总是 `Path`；个别平台给 `file://` URL，统一转成本地路径
        folder.into_path().ok().map(|p| p.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| format!("文件夹选择器异常：{e}"))?;
    Ok(picked)
}

/* ───────────────────────── 下载主流程 ───────────────────────── */

/// 取播放地址：先新接口，再退回旧接口，最后退回 `video_url` 字段。
async fn play_url(session: &SessionStore, video_id: i64, ep: u32) -> Result<String, String> {
    let origin = base();
    let token = session.token(&origin);
    let mut last_err = String::from("取播放地址失败");
    let primary = edge(
        &origin,
        "POST",
        &format!("/api/videos/{video_id}/episodes/{ep}/playback"),
        Some(json!({})),
        token.as_deref(),
    )
    .await;
    if let Ok(info) = &primary {
        if let Some(url) = main_stream(info) {
            return Ok(url);
        }
    } else if let Err(e) = &primary {
        last_err = e.clone();
    }
    match edge(
        &origin,
        "GET",
        &format!("/api/videos/{video_id}/play?ep={ep}&page_texts=0"),
        None,
        token.as_deref(),
    )
    .await
    {
        Ok(info) => main_stream(&info).ok_or_else(|| "接口没有返回播放地址".to_string()),
        Err(e) => Err(if last_err.is_empty() { e } else { last_err }),
    }
}

/// 从播放信息里取主码率地址：优先 `streams.main`，退回 `video_url`。
fn main_stream(info: &Value) -> Option<String> {
    let pick = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    pick(info.get("streams").and_then(|s| s.get("main")))
        .or_else(|| pick(info.get("video_url")))
}

/// 只接受 https 地址（m3u8 / key / 分片都走这条校验）。
///
/// 先过 [`parse_target`] 走一遍全局网络策略（内网/回环/认证信息等），
/// 再额外要求 https：上游本身是 https，降级到 http 一律拒绝。
fn ensure_https(raw: &str, what: &str) -> Result<String, String> {
    let url = parse_target(raw)?;
    if url.scheme() != "https" {
        return Err(format!(
            "只允许 https 的{what}地址：{}",
            raw.chars().take(80).collect::<String>()
        ));
    }
    Ok(url.to_string())
}

/// 拉文本（m3u8）。
async fn fetch_text(url: &str, what: &str) -> Result<String, String> {
    let target = ensure_https(url, what)?;
    let (_, bytes) = fetch_bytes(&target).await?;
    String::from_utf8(bytes).map_err(|_| format!("{what}不是合法 UTF-8"))
}

/// 解密 + 追加写盘，整段丢到阻塞线程池，不占用 async 运行时线程。
///
/// 单片最大 32MB，这里一次性解密再由 [`write_blocks`] 分块写，
/// 峰值内存 2× 单片，仍在可控范围（[`MAX_SEGMENT_BYTES`] 兜底）。
async fn decrypt_and_append(
    file: Arc<std::sync::Mutex<std::fs::File>>,
    key: Option<Vec<u8>>,
    iv: [u8; 16],
    cipher: Vec<u8>,
) -> Result<u64, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let plain = match &key {
            Some(k) => decrypt_segment(k, &iv, &cipher)?,
            None => cipher,
        };
        let len = plain.len() as u64;
        let mut guard = file.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .write_all(&plain)
            .and_then(|_| guard.flush())
            .map_err(|e| format!("写入临时分片失败：{e}"))?;
        Ok(len)
    })
    .await
    .map_err(|e| format!("写盘任务异常：{e}"))?
}

/// 下载并解密全部分片到临时 ts，返回已写入总字节。
async fn download_segments(
    app: &AppHandle,
    job: &DownloadJob,
    playlist: &HlsPlaylist,
    tmp: &Path,
) -> Result<u64, String> {
    // 没有 #EXT-X-KEY 说明是明文播放列表；有 key 时只支持 AES-128 / METHOD=NONE
    let no_key = HlsKey {
        method: "NONE".into(),
        uri: None,
        iv: None,
    };
    let key = playlist.key.as_ref().unwrap_or(&no_key);
    let method = key.method.as_str();
    if !matches!(method, "AES-128" | "NONE") {
        return Err(format!("不支持的加密方式：{method}"));
    }
    let aes_key = if method == "AES-128" {
        let uri = key
            .uri
            .as_ref()
            .ok_or_else(|| "#EXT-X-KEY 缺少 URI".to_string())?;
        let target = ensure_https(uri, "密钥")?;
        let (_, bytes) = fetch_bytes(&target).await?;
        if bytes.len() != 16 {
            return Err(format!("密钥长度异常：{} 字节", bytes.len()));
        }
        Some(bytes)
    } else {
        None
    };

    // 打开临时文件（追加写）。必须带 create：do_job 建好文件到真正开始下载之间，
    // 用户可能清理掉 .partial 目录，不重建就会 No such file or directory。
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(tmp)
        .map_err(|e| format!("打开临时文件失败：{e}"))?;
    let file = Arc::new(std::sync::Mutex::new(file));

    let total = playlist.segments.len() as u32;
    update_job(&job.id, |j| j.segments_total = total);

    let mut written = 0u64;
    for (index, segment) in playlist.segments.iter().enumerate() {
        // 每片之间检查取消（由 run_job 负责删临时文件）
        if is_canceled(&job.id) {
            return Err(CANCELED.into());
        }
        let target = ensure_https(segment, "分片")?;
        let (_, cipher) = fetch_bytes(&target).await?;
        if cipher.len() > MAX_SEGMENT_BYTES {
            return Err(format!(
                "分片超过 {}MB 上限",
                MAX_SEGMENT_BYTES / 1024 / 1024
            ));
        }
        let iv = segment_iv(key, playlist.media_sequence, index);
        let len = decrypt_and_append(file.clone(), aes_key.clone(), iv, cipher).await?;
        written += len;
        let done = index as u32 + 1;
        // total 用「已下片数 × 平均片长」估算，前端进度条才不会一开始就是 100%
        let est_total = written / done as u64 * total as u64;
        if let Some(snapshot) = update_job(&job.id, |j| {
            j.received = written;
            j.total = est_total;
            j.segments_done = done;
        }) {
            emit_progress(app, &snapshot);
        }
    }
    if is_canceled(&job.id) {
        return Err(CANCELED.into());
    }
    Ok(written)
}

/// 取消哨兵：用固定前缀识别，好和真实错误区分。
const CANCELED: &str = "__canceled__";

/// 运行一个任务：全程错误收口，绝不留在 running。
async fn run_job(app: AppHandle, id: String) {
    let Some(job) = JOBS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .items
        .iter()
        .find(|j| j.id == id)
        .cloned()
    else {
        return;
    };
    if let Some(snapshot) = update_job(&id, |j| j.status = "running".into()) {
        emit_progress(&app, &snapshot);
    }
    match do_job(&app, &job, &id).await {
        Ok(file) => {
            let path = file.to_string_lossy().to_string();
            if let Some(snapshot) = update_job(&id, |j| {
                j.status = "done".into();
                j.file = Some(path);
                j.error = None;
                j.segments_done = j.segments_total;
                if j.total > 0 {
                    j.received = j.total.max(j.received);
                }
            }) {
                emit_progress(&app, &snapshot);
            }
        }
        Err(e) if e == CANCELED || e.starts_with("已取消") => {
            if let Some(snapshot) = update_job(&id, |j| {
                j.status = "canceled".into();
                j.error = Some("已取消".into());
            }) {
                emit_progress(&app, &snapshot);
            }
        }
        Err(e) => {
            if let Some(snapshot) = update_job(&id, |j| {
                j.status = "failed".into();
                j.error = Some(e.chars().take(300).collect::<String>());
            }) {
                emit_progress(&app, &snapshot);
            }
        }
    }
    JOBS.lock()
        .unwrap_or_else(|e| e.into_inner())
        .canceled
        .retain(|c| c != &id);
}

/// 真实下载：m3u8 → 分片 → 临时 ts →（ffmpeg 转码）→ 目标文件。
///
/// 临时文件在 `finally` 语义下清理：除了成功移动走的那一份，其余都删掉。
async fn do_job(app: &AppHandle, job: &DownloadJob, id: &str) -> Result<PathBuf, String> {
    // 取播放地址（带登录态 token；登录与否都能拿到，游客也能下载）
    let session = app.state::<crate::api::Api>();
    let m3u8 = play_url(&session.session, job.video_id, job.ep).await?;
    let target = ensure_https(&m3u8, "播放")?;
    let text = fetch_text(&target, "播放列表").await?;
    let playlist = parse_m3u8(&target, &text)?;
    if playlist.segments.len() > MAX_SEGMENTS {
        return Err(format!(
            "分片过多（{} 片），超过 {MAX_SEGMENTS} 上限",
            playlist.segments.len()
        ));
    }

    let root = match job.root.as_deref().map(PathBuf::from) {
        // 优先用入队时记下的根：用户中途改下载目录不打断这一单
        Some(root) => root,
        None => root_dir(app)?,
    };
    let partial = root.join(PARTIAL_DIR);
    std::fs::create_dir_all(&partial).map_err(|e| format!("创建临时目录失败：{e}"))?;
    let seq = PARTIAL_SEQ.fetch_add(1, Ordering::Relaxed);
    // 临时文件名只用 job id（形如 117-1），不要再套剧名，避免出现带括号的怪名字
    let tmp = partial.join(format!("{}-{seq}.ts", sanitize_filename(id)));
    let _ = std::fs::remove_file(&tmp);
    std::fs::write(&tmp, b"").map_err(|e| format!("创建临时文件失败：{e}"))?;

    // 从这里开始任何提前返回都要顺手删掉临时文件
    let written = match download_segments(app, job, &playlist, &tmp).await {
        Ok(n) => n,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    };
    if is_canceled(id) {
        let _ = std::fs::remove_file(&tmp);
        return Err(CANCELED.into());
    }
    if written == 0 {
        let _ = std::fs::remove_file(&tmp);
        return Err("没有下载到任何数据".into());
    }

    // 目标目录：`<root>/<剧名 (id)>/`（两种扩展名共用同一目录）。
    // root 默认是 `<Downloads>/HGhub`，用户自定义时就等于他选的那个文件夹。
    let dir = output_path(
        &root,
        &job.title,
        job.video_id,
        job.ep,
        "mp4",
    );
    let dir = dir.parent().map(Path::to_path_buf).unwrap_or_else(|| root.clone());
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败：{e}"))?;

    if let Some(program) = probe_ffmpeg() {
        let mp4 = dir.join(episode_filename(job.ep, "mp4"));
        if transcode_blocking(program, tmp.clone(), mp4.clone())
            .await
            .is_ok()
        {
            let _ = std::fs::remove_file(&tmp);
            cleanup_partial(&partial);
            return Ok(mp4);
        }
        // ffmpeg 失败（老版本不支持某个 ts）：删掉半成品，回退保留 ts
        let _ = std::fs::remove_file(&mp4);
    }
    // 没有 ffmpeg / 转码失败：直接把临时 ts 移到目标位置
    let ts = dir.join(episode_filename(job.ep, "ts"));
    std::fs::rename(&tmp, &ts)
        .or_else(|_| {
            // 跨卷 rename 会失败，退回「复制 + 删源」
            std::fs::copy(&tmp, &ts).map(|_| {
                let _ = std::fs::remove_file(&tmp);
            })
        })
        .map_err(|e| format!("移动文件失败：{e}"))?;
    cleanup_partial(&partial);
    Ok(ts)
}

/// 只在 `.partial` 已经空了的时候删掉它：用户自选下载目录时，
/// 一个永远留着空目录会让目录看着不干净；但还有别的任务在跑时不能删。
fn cleanup_partial(partial: &Path) {
    if std::fs::read_dir(partial)
        .map(|mut it| it.next().is_none())
        .unwrap_or(false)
    {
        let _ = std::fs::remove_dir(partial);
    }
}

/// ffmpeg 转 mp4（`-c copy`，秒级完成，不重编码）。
async fn transcode_blocking(program: PathBuf, input: PathBuf, output: PathBuf) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let status = std::process::Command::new(&program)
            .arg("-y")
            .arg("-hide_banner")
            .arg("-loglevel")
            .arg("error")
            .arg("-i")
            .arg(&input)
            .arg("-c")
            .arg("copy")
            .arg("-movflags")
            .arg("+faststart")
            .arg(&output)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map_err(|e| format!("启动 ffmpeg 失败：{e}"))?;
        if status.success() && output.exists() {
            Ok(())
        } else {
            Err(format!("ffmpeg 退出码 {:?}", status.code()))
        }
    })
    .await
    .map_err(|e| format!("转码任务异常：{e}"))?
}

/* ───────────────────────── 测试 ───────────────────────── */

#[cfg(test)]
mod tests {
    use super::*;

    const PL_URL: &str = "https://cdn.example.com/videos5/ab/cd.m3u8?auth_key=1";

    #[test]
    fn parses_key_iv_and_segments() {
        let text = concat!(
            "#EXTM3U\n",
            "#EXT-X-VERSION:3\n",
            "#EXT-X-TARGETDURATION:4\n",
            "#EXT-X-MEDIA-SEQUENCE:0\n",
            "#EXT-X-KEY:METHOD=AES-128,URI=\"https://cdn.example.com/crypt.key?auth_key=2\",IV=0x0123456789abcDEF0123456789abcdef\n",
            "#EXTINF:4.000,\n",
            "seg-0.ts\n",
            "#EXTINF:4.000,\n",
            "https://cdn.example.com/seg-1.ts?auth_key=3\n",
            "#EXTINF:3.200,\n",
            "/abs/seg-2.ts\n",
            "#EXT-X-ENDLIST\n",
        );
        let pl = parse_m3u8(PL_URL, text).expect("parse");
        let key = pl.key.expect("key");
        assert_eq!(key.method, "AES-128");
        assert_eq!(
            key.uri.as_deref(),
            Some("https://cdn.example.com/crypt.key?auth_key=2")
        );
        assert_eq!(
            key.iv,
            Some([
                0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab,
                0xcd, 0xef
            ])
        );
        assert_eq!(pl.segments.len(), 3);
        // 相对路径按 m3u8 自身地址解析
        assert_eq!(pl.segments[0], "https://cdn.example.com/videos5/ab/seg-0.ts");
        assert_eq!(pl.segments[1], "https://cdn.example.com/seg-1.ts?auth_key=3");
        assert_eq!(pl.segments[2], "https://cdn.example.com/abs/seg-2.ts");
    }

    #[test]
    fn missing_iv_falls_back_to_media_sequence() {
        let text = concat!(
            "#EXTM3U\n",
            "#EXT-X-MEDIA-SEQUENCE:7\n",
            "#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n",
            "#EXTINF:4,\n",
            "a.ts\n",
            "#EXTINF:4,\n",
            "b.ts\n",
            "#EXTINF:4,\n",
            "c.ts\n",
        );
        let pl = parse_m3u8(PL_URL, text).expect("parse");
        let key = pl.key.expect("key");
        assert_eq!(key.iv, None);
        assert_eq!(pl.media_sequence, 7);
        assert_eq!(pl.segments.len(), 3);
        // 第 0 片用 media sequence(7)，第 1 片 8 ...
        let mut expect = [0u8; 16];
        expect[8..].copy_from_slice(&7u64.to_be_bytes());
        assert_eq!(segment_iv(&key, pl.media_sequence, 0), expect);
        let mut expect8 = [0u8; 16];
        expect8[8..].copy_from_slice(&8u64.to_be_bytes());
        assert_eq!(segment_iv(&key, pl.media_sequence, 1), expect8);
    }

    #[test]
    fn explicit_iv_wins_over_sequence() {
        let iv = parse_iv_hex("0xffeeddccbbaa99887766554433221100").unwrap();
        let key = HlsKey {
            method: "AES-128".into(),
            uri: None,
            iv: Some(iv),
        };
        assert_eq!(segment_iv(&key, 99, 5), iv);
        assert_eq!(parse_iv_hex("0x1234"), None);
        assert_eq!(parse_iv_hex("zz23456789abcdef0123456789abcdef"), None);
    }

    #[test]
    fn rejects_playlist_without_segments() {
        let text = "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n";
        assert!(parse_m3u8(PL_URL, text).is_err());
    }

    #[test]
    fn sanitizes_dangerous_filenames() {
        // 路径穿越必须彻底消失
        let evil = sanitize_filename("../../etc/passwd");
        assert!(!evil.contains('/'));
        assert!(!evil.contains('\\'));
        assert!(!evil.starts_with('.'));
        assert_eq!(evil, "_.._etc_passwd");

        // Windows 非法字符
        let bad = sanitize_filename("a/b:c*?\"<>|d");
        assert_eq!(bad, "a_b_c______d");

        // 首尾空白与点被裁掉；纯点/空串交给兜底
        assert_eq!(sanitize_filename("  ..名字..  "), "名字");
        assert_eq!(sanitize_filename("..."), "");
        assert_eq!(safe_dir_name("...", 117), "视频117");
        assert_eq!(safe_dir_name("  ", 9), "视频9");
        assert_eq!(safe_dir_name("正常剧名", 9), "正常剧名 (9)");
        // 同名不同剧必须落到不同目录，否则第N集.mp4 会静默互相覆盖
        assert_ne!(
            output_path(Path::new("/dl"), "同名剧", 117, 1, "mp4"),
            output_path(Path::new("/dl"), "同名剧", 999, 1, "mp4")
        );

        // 结果必须是单个普通文件名组件
        for raw in ["../../etc/passwd", "a/b", "\0evil", "C:\\Windows\\x"] {
            let out = sanitize_filename(raw);
            let p = Path::new(&out);
            assert_eq!(p.components().count(), 1, "unsafe: {raw} -> {out}");
            assert!(p.is_relative());
        }
    }

    #[test]
    fn builds_output_path_under_downloads() {
        let path = output_path(Path::new("/dl/HGhub"), "../坏/剧名", 42, 3, "mp4");
        assert_eq!(
            path,
            Path::new("/dl")
                .join("HGhub")
                .join("_坏_剧名 (42)")
                .join("第3集.mp4")
        );
        // 不允许出现 HGhub/HGhub 的重复嵌套（曾因调用方已带一层而多拼一次）
        assert!(!path.to_string_lossy().contains("HGhub/HGhub"));
        assert_eq!(episode_filename(1, "ts"), "第1集.ts");
    }

    #[test]
    fn custom_root_is_used_as_is_without_hghub_layer() {
        // 自定义根就是用户选的那个文件夹本身：路径直接落在它下面，不再套一层 HGhub
        let path = output_path(Path::new("/custom"), "剧名", 5, 1, "mp4");
        assert_eq!(path, Path::new("/custom/剧名 (5)/第1集.mp4"));
        assert!(!path.to_string_lossy().contains(ROOT_DIR));
        // 自定义根下也不允许出现重复嵌套
        assert!(!path.to_string_lossy().contains("HGhub/HGhub"));
    }

    #[test]
    fn default_root_keeps_single_hghub_layer() {
        // 默认根 = <系统下载目录>/HGhub，拼出来的成品只该带一层 HGhub
        let downloads = Path::new("/Users/someone/Downloads");
        let root = downloads.join(ROOT_DIR);
        assert_eq!(root, Path::new("/Users/someone/Downloads/HGhub"));
        let path = output_path(&root, "剧名", 5, 1, "mp4");
        assert_eq!(
            path,
            Path::new("/Users/someone/Downloads/HGhub/剧名 (5)/第1集.mp4")
        );
        assert!(!path.to_string_lossy().contains("HGhub/HGhub"));
        assert_eq!(
            path.to_string_lossy().matches("HGhub").count(),
            1,
            "默认根只能有一层 HGhub：{}",
            path.display()
        );
    }

    #[test]
    fn parses_custom_root_config_and_falls_back_on_broken_json() {
        // 正常配置
        assert_eq!(
            parse_custom_root(r#"{"root":"/Volumes/work/hg"}"#),
            Some(PathBuf::from("/Volumes/work/hg"))
        );
        // 带空白的值会被 trim
        assert_eq!(
            parse_custom_root(r#"{"root":"  /tmp/hg  "}"#),
            Some(PathBuf::from("/tmp/hg"))
        );
        // 恢复默认写的是 {"root":null}
        assert_eq!(parse_custom_root(r#"{"root":null}"#), None);
        // 空串 / 缺字段 / 非字符串 / 坏 JSON 一律回退默认
        assert_eq!(parse_custom_root(r#"{"root":""}"#), None);
        assert_eq!(parse_custom_root(r#"{"root":"   "}"#), None);
        assert_eq!(parse_custom_root(r#"{}"#), None);
        assert_eq!(parse_custom_root(r#"{"root":123}"#), None);
        assert_eq!(parse_custom_root(r#"{"base":"/x"}"#), None);
        assert_eq!(parse_custom_root("not json at all"), None);
        assert_eq!(parse_custom_root(""), None);
        assert_eq!(parse_custom_root(r#"{"root":"/tmp/x""#), None);
    }

    #[test]
    fn config_file_roundtrip_restores_and_clears_custom_root() {
        // 用独立临时目录，避免和真实 app_data 的进程级全局状态互相干扰
        let dir = std::env::temp_dir().join(format!(
            "hghub-dl-dir-{}-{}",
            std::process::id(),
            PARTIAL_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join(DIR_CONFIG_FILE);

        // 文件不存在 → 没有自定义根
        assert_eq!(read_custom_root(&config), None);

        // 写成自定义根后能读回
        std::fs::write(&config, json!({"root": "/Volumes/work/hg"}).to_string()).unwrap();
        assert_eq!(
            read_custom_root(&config),
            Some(PathBuf::from("/Volumes/work/hg"))
        );

        // 文件坏掉 → 回退默认（None），不能 panic
        std::fs::write(&config, "{oops").unwrap();
        assert_eq!(read_custom_root(&config), None);

        // bind 后全局状态与文件一致；坏文件不影响默认行为
        bind(&dir);
        assert_eq!(custom_root(), None);
        std::fs::write(&config, json!({"root": "/tmp/hg-out"}).to_string()).unwrap();
        bind(&dir);
        assert_eq!(custom_root(), Some(PathBuf::from("/tmp/hg-out")));

        // 恢复默认：落盘成 {"root":null}，内存也回到默认
        store_custom_root(None).unwrap();
        assert_eq!(custom_root(), None);
        assert_eq!(read_custom_root(&config), None);
        assert!(std::fs::read_to_string(&config).unwrap().contains("null"));

        // 设成自定义根：落盘可再次读回
        store_custom_root(Some(PathBuf::from("/tmp/hg-out2"))).unwrap();
        assert_eq!(custom_root(), Some(PathBuf::from("/tmp/hg-out2")));
        assert_eq!(
            read_custom_root(&config),
            Some(PathBuf::from("/tmp/hg-out2"))
        );

        // 收尾：别把全局自定义根留给同进程的其它测试
        store_custom_root(None).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writable_dir_check_rejects_files_and_creates_missing_dirs() {
        let base = std::env::temp_dir().join(format!(
            "hghub-dl-writable-{}-{}",
            std::process::id(),
            PARTIAL_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        // 不存在的多级目录：应该被创建出来
        let nested = base.join("a/b/c");
        assert!(!nested.exists());
        ensure_writable_dir(&nested).expect("应能创建并写入");
        assert!(nested.is_dir());
        // 试写文件必须已被清掉，不能留垃圾
        let leftovers = std::fs::read_dir(&nested).unwrap().count();
        assert_eq!(leftovers, 0, "试写文件应被删除");

        // 传一个已存在的普通文件：必须报错而不是当成目录用
        let file = base.join("plain.txt");
        std::fs::write(&file, b"x").unwrap();
        assert!(ensure_writable_dir(&file).is_err());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn job_records_root_snapshot() {
        // 入队时的根会被序列化进 download_list / 进度事件里
        let mut job = DownloadJob::new("5-1".into(), 5, 1, "剧名".into());
        assert_eq!(job.root, None);
        job.root = Some("/custom".into());
        let value = job.to_value();
        assert_eq!(value["root"], "/custom");
    }

    #[test]
    fn decrypt_roundtrip_strips_padding() {
        // 用已知 key/iv 构造 AES-128-CBC 密文（纯 Rust 加密方便手算）
        use aes::cipher::{BlockEncrypt, KeyInit};
        let key = *b"0123456789abcdef";
        let iv = [0u8; 16];
        let cipher = Aes128::new_from_slice(&key).unwrap();
        let mut plain = vec![0x47u8; 32];
        plain.extend_from_slice(&[0x00u8; 13]); // 45 字节 + 3 字节填充 = 48
        let pad = 16 - (plain.len() % 16);
        plain.extend(std::iter::repeat(pad as u8).take(pad));
        let mut prev = iv;
        let mut ct = Vec::new();
        for chunk in plain.chunks(16) {
            let mut block = [0u8; 16];
            for i in 0..16 {
                block[i] = chunk[i] ^ prev[i];
            }
            cipher.encrypt_block((&mut block).into());
            ct.extend_from_slice(&block);
            prev = block;
        }
        let out = decrypt_segment(&key, &iv, &ct).unwrap();
        assert_eq!(out.len(), 45);
        assert_eq!(out[0], 0x47);
        assert_eq!(&out[32..], &[0u8; 13]);

        // 非法长度
        assert!(decrypt_segment(&key, &iv, &[0u8; 17]).is_err());
    }

    #[test]
    fn ffmpeg_probe_rejects_bogus_path() {
        // 不依赖机器上是否装了 ffmpeg：只验证不存在的路径一定探测失败
        let pit = PathBuf::from("/nonexistent/hghub-ffmpeg-probe");
        assert!(!pit.is_file());
        assert!(!ffmpeg_works(&pit));
    }

    /// 联网冒烟：真实取播放地址，只下前 2 片验证解密（首字节 0x47）。
    ///
    /// 默认 `#[ignore]`，需要真实网络时手动跑：
    /// `HGHUB_DL_VIDEO=117 HGHUB_DL_EP=1 cargo test --lib -- --ignored real_download`
    #[tokio::test]
    #[ignore = "需要真实网络与上游可用"]
    async fn real_download_first_segments_decrypt() {
        let video_id: i64 = std::env::var("HGHUB_DL_VIDEO")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(117);
        let ep: u32 = std::env::var("HGHUB_DL_EP")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1);
        let store = SessionStore::new();
        let m3u8 = play_url(&store, video_id, ep).await.expect("取播放地址");
        let target = ensure_https(&m3u8, "播放").expect("https");
        let text = fetch_text(&target, "播放列表").await.expect("拉 m3u8");
        let playlist = parse_m3u8(&target, &text).expect("解析 m3u8");
        assert!(playlist.segments.len() > 2, "分片太少");
        let key = playlist.key.as_ref().expect("需要有 EXT-X-KEY");
        let key_url = ensure_https(key.uri.as_deref().expect("key uri"), "密钥").expect("https");
        let (_, aes_key) = fetch_bytes(&key_url).await.expect("拉 key");
        assert_eq!(aes_key.len(), 16);
        for index in 0..2 {
            let url = ensure_https(&playlist.segments[index], "分片").expect("https");
            let (_, cipher) = fetch_bytes(&url).await.expect("拉分片");
            let iv = segment_iv(key, playlist.media_sequence, index);
            let plain = decrypt_segment(&aes_key, &iv, &cipher).expect("解密");
            assert_eq!(plain[0], 0x47, "第 {index} 片解密后不是 TS 同步字节");
        }
    }

    /// 联网全链路：真实下载指定集的**全部分片** → 拼接 → ffmpeg 转 MP4 → ffprobe 校验。
    ///
    /// 默认 `#[ignore]`，手动跑：
    /// `HGHUB_DL_VIDEO=117 HGHUB_DL_EP=1 HGHUB_DL_OUT=/tmp/dl-check cargo test --lib -- --ignored full_download_pipeline`
    #[tokio::test]
    #[ignore = "需要真实网络与上游可用"]
    async fn full_download_pipeline() {
        let video_id: i64 = std::env::var("HGHUB_DL_VIDEO")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(117);
        let ep: u32 = std::env::var("HGHUB_DL_EP")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1);
        let out = std::env::var("HGHUB_DL_OUT").unwrap_or_else(|_| "/tmp/hg-dl-check".into());
        let out = PathBuf::from(out);
        std::fs::create_dir_all(&out).expect("建输出目录");

        let store = SessionStore::new();
        let m3u8 = play_url(&store, video_id, ep).await.expect("取播放地址");
        let target = ensure_https(&m3u8, "播放").expect("https");
        let text = fetch_text(&target, "播放列表").await.expect("拉 m3u8");
        let playlist = parse_m3u8(&target, &text).expect("解析 m3u8");
        let key = playlist.key.as_ref().expect("需要有 EXT-X-KEY");
        let key_url = ensure_https(key.uri.as_deref().expect("key uri"), "密钥").expect("https");
        let (_, aes_key) = fetch_bytes(&key_url).await.expect("拉 key");

        // 与 do_job 相同的方式逐片解密追加写入，确保写盘路径也被覆盖到
        let ts = out.join(format!("{video_id}-{ep}.ts"));
        let _ = std::fs::remove_file(&ts);
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&ts)
            .expect("创建临时文件");
        use std::io::Write as _;
        let total = playlist.segments.len();
        let mut bytes = 0usize;
        for (index, seg) in playlist.segments.iter().enumerate() {
            let url = ensure_https(seg, "分片").expect("https");
            let (_, cipher) = fetch_bytes(&url).await.expect("拉分片");
            let iv = segment_iv(key, playlist.media_sequence, index);
            let plain = decrypt_segment(&aes_key, &iv, &cipher).expect("解密");
            assert_eq!(plain[0], 0x47, "第 {index} 片解密后不是 TS 同步字节");
            file.write_all(&plain).expect("写盘");
            bytes += plain.len();
            if (index + 1) % 20 == 0 || index + 1 == total {
                println!("  {}/{} 片，{:.1} MB", index + 1, total, bytes as f64 / 1_048_576.0);
            }
        }
        drop(file);
        println!("TS 完成：{} 字节 → {}", bytes, ts.display());

        let mp4 = out.join(format!("{video_id}-{ep}.mp4"));
        let program = probe_ffmpeg().expect("需要 ffmpeg 才能验证转码");
        // 复用生产路径的转码函数，而不是另写一份
        transcode_blocking(program, ts.clone(), mp4.clone())
            .await
            .expect("ffmpeg 转 mp4");
        assert!(mp4.is_file(), "应有 mp4 产出");
        let size = std::fs::metadata(&mp4).expect("mp4 元数据").len();
        println!("MP4 完成：{} 字节 → {}", size, mp4.display());
        assert!(size > 1_000_000, "mp4 太小，可能转码失败");

        // ffprobe 校验：必须能识别出视频流
        let probe = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=codec_name", "-of", "csv=p=0"])
            .arg(&mp4)
            .output()
            .expect("跑 ffprobe");
        let codec = String::from_utf8_lossy(&probe.stdout).trim().to_string();
        println!("ffprobe codec = {codec}");
        assert!(!codec.is_empty(), "ffprobe 未能识别视频流");
    }
}
