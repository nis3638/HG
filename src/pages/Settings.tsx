import { useEffect, useRef, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { api, APP_VERSION, hostOf, logLine, platform, type UpdateInfo } from "../api";
import { useStore } from "../store";
import { Modal, Toggle } from "../components/ui";
import LinePicker from "../components/LinePicker";
import { copyPlaybackLog, initPlaybackLog, setPlaybackLog, usePlaybackLog } from "../playbackDiagnostics";
import { useDownloads } from "../downloads";
import type { DownloadItem } from "../types";
import { IBack, IBoltF, IBroom, IChevR, IDownload, IHeart, IInfo, ILink, ILockF, IMoon, IRefresh, IRestore, ISettings, ISun, ITrash, IVolMute } from "../icons";

/** 下载状态 → 中文文案 */
function downloadStatusText(it: DownloadItem, pct: number): string {
  switch (it.status) {
    case "queued": return "排队中";
    case "running": return `下载中 ${pct}%`;
    case "done": return "已完成";
    case "failed": return "下载失败";
    case "canceled": return "已取消";
  }
}

/* ── 下载目录（后端 download_dir_get / set / pick） ──
   命令都在 Rust 侧（api.ts 不允许改），所以这里直接 invoke。
   注意：这几个命令本身不碰网络，失败也不该影响整页，全部安静处理。 */
const downloadDirGet = () => invoke<string>("download_dir_get");
const downloadDirSet = (path: string | null) => invoke<string>("download_dir_set", { path });
const downloadDirPick = () => invoke<string | null>("download_dir_pick");

/** 兜底 toast 文案：把后端返回的错误串压成一句人话 */
function dirErrText(e: unknown, fallback: string): string {
  const msg = typeof e === "string" ? e : e instanceof Error ? e.message : "";
  logLine(`[settings] download_dir → ${msg || String(e)}`);
  return msg ? (msg.length > 120 ? `${msg.slice(0, 120)}…` : msg) : fallback;
}

/** 文件夹图标（icons.tsx 里没有，且本任务不允许改它，就地画一个同风格线条图标） */
function IFolder({ size = 16, className = "" }: { size?: number; className?: string }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" className={className} fill="none" stroke="currentColor"
      strokeWidth={2} strokeLinecap="round" strokeLinejoin="round" aria-hidden>
      <path d="M3.2 7.5A2.5 2.5 0 0 1 5.7 5h3.4l2 2.4h7.2a2.5 2.5 0 0 1 2.5 2.5v7.6a2.5 2.5 0 0 1-2.5 2.5H5.7a2.5 2.5 0 0 1-2.5-2.5Z" />
    </svg>
  );
}

/** 路径去掉尾部斜杠、统一分隔符并小写，便于比较 */
function normPath(s: string): string {
  return s.trim().replace(/[\\/]+$/, "").replace(/\//g, "\\").toLowerCase();
}

/** a 是否以 b 结尾（按路径段比较，避免 `/x/HGhub2` 被当成 `/x/HGhub`） */
function endsWithDir(a: string, b: string): boolean {
  const x = normPath(a);
  const y = normPath(b);
  return x === y || x.endsWith(`\\${y}`);
}

/** 路径过长时保留头尾、中间省略。
 *  量「父容器」的可用宽度（自身的 clientWidth 会被内容撑开或为 0，不可靠），
 *  用 canvas 按元素实际字体量文字宽度，二分出放得下的「头…尾」；
 *  再叠 ResizeObserver 跟随宽度变化。量不出来就交给 CSS truncate 兜底。 */
function EllipsisPath({ path, className = "" }: { path: string; className?: string }) {
  const boxRef = useRef<HTMLSpanElement | null>(null);
  const [shown, setShown] = useState(path);

  useEffect(() => {
    const el = boxRef.current;
    const host = el?.parentElement;
    if (!el || !host) { setShown(path); return; }
    const ctx = document.createElement("canvas").getContext("2d");
    if (!ctx) { setShown(path); return; } // 量不出宽度：交给 CSS truncate 兜底

    const fit = (limit: number) => {
      if (limit <= 0) return path;
      const cs = getComputedStyle(el);
      ctx.font = `${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`;
      const width = (s: string) => ctx.measureText(s).width;
      if (width(path) <= limit) return path; // 放得下就不省略
      // 尾部固定留目录名（至多 12 字），二分「头」能保留多少字符
      const tail = path.slice(path.length > 18 ? -12 : -6);
      let lo = 0;
      let hi = path.length - 1;
      let best = `…${tail}`;
      while (lo <= hi) {
        const keep = (lo + hi) >> 1;
        const candidate = `${path.slice(0, keep)}…${tail}`;
        if (width(candidate) <= limit) { best = candidate; lo = keep + 1; } else { hi = keep - 1; }
      }
      return best;
    };

    const update = () => setShown(fit(host.clientWidth));
    update();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(update);
    ro.observe(host);
    return () => ro.disconnect();
  }, [path]);

  return (
    <span ref={boxRef} title={path} className={`block truncate ${className}`}>
      {shown}
    </span>
  );
}

/* 独立设置页：线路 / 外观 / 播放 / 本地数据 / 清理缓存 / 网络诊断 / 关于
   入口：Windows 侧栏「设置」、Android「我的」右上角齿轮 */
export default function Settings({ onBack, wide }: { onBack: () => void; wide: boolean }) {
  const { theme, setTheme, favs, history, muteOnStartup, setMuteOnStartup, strictSecurity, strictSecurityReady, securityPending, cliRelaxed, setStrictSecurity, toast } = useStore();
  const [about, setAbout] = useState(false);
  const [clearOpen, setClearOpen] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [lineOpen, setLineOpen] = useState(false);
  const [lineBase, setLineBase] = useState("");
  const [checking, setChecking] = useState(false);
  const [update, setUpdate] = useState<UpdateInfo | null>(null);
  const playbackLog = usePlaybackLog();
  const [copyingLog, setCopyingLog] = useState(false);
  const download = useDownloads();

  const readLine = () => {
    api.lineState().then((s) => setLineBase(s.base)).catch(() => {});
  };
  useEffect(readLine, []);
  useEffect(() => { void initPlaybackLog(); }, []);

  /* ── 下载目录 ── */
  /** null = 还没读到（读失败也保持 null，行内显示「读取中…/不可用」，不报错） */
  const [dlDir, setDlDir] = useState<string | null>(null);
  const [dirBusy, setDirBusy] = useState(false);
  /** 默认目录（后端传 null 恢复默认后返回的路径）；与当前不同就说明已被自定义 */
  const [dlDefault, setDlDefault] = useState<string | null>(null);
  const dirAlive = useRef(true);

  const readDlDir = async () => {
    try {
      const p = await downloadDirGet();
      if (dirAlive.current && typeof p === "string" && p) setDlDir(p);
    } catch (e) {
      // 后端还没就绪 / 浏览器预览：安静处理，设置页其余部分照常可用
      logLine(`[settings] download_dir_get → ${String(e)}`);
    }
  };
  useEffect(() => {
    dirAlive.current = true;
    void readDlDir();
    return () => { dirAlive.current = false; };
  }, []);

  /* 是否仍是默认目录：拿到过「恢复默认」返回的路径就精确对比；
     否则按默认根的尾段判断（桌面端 <系统下载目录>/HGhub，Android 直接写 Downloads）。
     判断不出来时当作未自定义 → 不显示「恢复默认」，避免给出无效按钮。 */
  const dlDirName = "HGhub";
  const isDefaultDir = (() => {
    if (!dlDir) return true;
    if (dlDefault) return normPath(dlDir) === normPath(dlDefault);
    return endsWithDir(dlDir, dlDirName) || endsWithDir(dlDir, `Downloads/${dlDirName}`);
  })();

  /** 更改位置：先让用户选目录，取消（null）就什么都不做 */
  const changeDlDir = async () => {
    if (dirBusy) return;
    setDirBusy(true);
    try {
      const picked = await downloadDirPick();
      if (!picked) return; // 用户取消
      const next = await downloadDirSet(picked);
      setDlDir(next);
      toast("下载位置已更改", "ok");
    } catch (e) {
      toast(dirErrText(e, "更改下载位置失败"), "info");
    } finally {
      if (dirAlive.current) setDirBusy(false);
    }
  };

  /** 恢复默认：记住恢复后得到的路径，之后用它判断「当前是否为默认」 */
  const restoreDlDir = async () => {
    if (dirBusy) return;
    setDirBusy(true);
    try {
      const next = await downloadDirSet(null);
      setDlDir(next);
      setDlDefault(next);
      toast("已恢复默认下载位置", "ok");
    } catch (e) {
      toast(dirErrText(e, "恢复默认下载位置失败"), "info");
    } finally {
      if (dirAlive.current) setDirBusy(false);
    }
  };

  const checkUpdate = async () => {
    setChecking(true);
    try {
      const info = await api.checkUpdate();
      if (info.has_update) setUpdate(info);
      else toast(`已是最新版本 v${info.current}`, "ok");
    } catch (e) {
      toast((e as Error).message || "检查更新失败", "info");
    } finally {
      setChecking(false);
    }
  };

  const Section = ({ title, children }: { title: string; children: ReactNode }) => (
    <>
      <div className="text-[10.5px] font-semibold text-dim tracking-wide px-1 mt-4 mb-1.5">{title}</div>
      <div className="rounded-(--r-md) bg-s2 divide-y divide-s3">{children}</div>
    </>
  );

  return (
    <div className="absolute inset-0 bg-bg flex flex-col">
      <div className="shrink-0 relative overflow-hidden bg-s1" style={{ paddingTop: "var(--sat, 0px)" }}>
        <div className="absolute inset-0 pointer-events-none" style={{ background: "radial-gradient(90% 120% at 100% 0%, var(--p-pc) 0%, transparent 60%)", opacity: 0.32 }} />
        <div className="relative px-3 pt-2 pb-4">
          <button onClick={onBack} aria-label="返回" className="w-10 h-10 rounded-full flex items-center justify-center text-on hover:bg-s3 pressable"><IBack size={20} /></button>
          <div className="px-2 mt-1 flex items-end justify-between">
            <div>
              <div className="flex items-center gap-2">
                <span className="w-9 h-9 rounded-(--r-sm) bg-pc text-on-pc flex items-center justify-center"><ISettings size={20} strokeWidth={1.7} /></span>
                <span className="text-[24px] font-bold tracking-wide text-on">设置</span>
              </div>
              <div className="text-[11px] text-mut mt-1">外观 · 播放 · 本地数据 · 诊断</div>
            </div>
          </div>
        </div>
      </div>

      <div className="flex-1 scroll-y px-4 pt-1 pb-10">
        <div className={wide ? "max-w-[720px] mx-auto" : ""}>
          <Section title="外观">
            <div className="flex items-center gap-3 px-3.5 py-3">
              <span className="w-8 h-8 rounded-full bg-s3 flex items-center justify-center text-primary">{theme === "dark" ? <IMoon size={16} /> : <ISun size={16} />}</span>
              <div className="flex-1">
                <div className="text-[12.5px] text-on">深色外观</div>
                <div className="text-[10.5px] text-mut">跟随设计稿的 Fluent 深色</div>
              </div>
              <Toggle on={theme === "dark"} onChange={(on) => setTheme(on ? "dark" : "light")} label="深色外观" />
            </div>
          </Section>

          <Section title="播放">
            <div className="flex items-center gap-3 px-3.5 py-3">
              <span className="w-8 h-8 rounded-full bg-s3 flex items-center justify-center text-primary"><IVolMute size={16} /></span>
              <div className="flex-1 min-w-0">
                <div className="text-[12.5px] text-on">启动时静音</div>
                <div className="text-[10.5px] text-mut">默认开启，每次启动均静音；关闭后记住上次静音状态。下次启动生效。</div>
              </div>
              <Toggle on={muteOnStartup} onChange={setMuteOnStartup} label="启动时静音" />
            </div>
          </Section>

          {/* 下载：ffmpeg 状态 + 任务列表（进度来自 download://progress 事件） */}
          <Section title="下载">
            {download.lastError && (
              <div role="alert" className="flex items-start gap-2 px-3.5 py-2.5" style={{ background: "rgba(255,99,99,.12)" }}>
                <IInfo size={14} className="shrink-0 mt-0.5 text-danger" />
                <div className="flex-1 min-w-0 text-[10.5px] leading-relaxed text-danger break-all">{download.lastError}</div>
              </div>
            )}

            {/* ffmpeg 检测状态 */}
            <div className="flex items-center gap-3 px-3.5 py-3">
              <span className="w-8 h-8 rounded-full bg-s3 flex items-center justify-center text-primary"><IDownload size={16} /></span>
              <div className="flex-1 min-w-0">
                <div className="text-[12.5px] text-on">ffmpeg</div>
                {download.ffmpeg === null ? (
                  <div className="text-[10.5px] text-mut">检测中…</div>
                ) : download.ffmpeg ? (
                  <div className="text-[10.5px] text-mint">已就绪（将保存为 MP4）</div>
                ) : (
                  <>
                    <div className="text-[10.5px] text-mut">未检测到 ffmpeg，将保存为 .ts 文件</div>
                    <div className="text-[10px] text-dim leading-relaxed mt-0.5">
                      安装 ffmpeg 后可自动转为 MP4；可用环境变量 HGHUB_FFMPEG 指定路径
                    </div>
                  </>
                )}
              </div>
              <span className={`shrink-0 w-2 h-2 rounded-full ${download.ffmpeg === null ? "bg-dim" : download.ffmpeg ? "bg-mint" : "bg-amber"}`} />
            </div>

            {/* 下载位置：当前目录 + 更改 / 恢复默认（只影响之后新开始的任务） */}
            <div className="px-3.5 py-3">
              <div className="flex items-center gap-3">
                <span className="w-8 h-8 shrink-0 rounded-full bg-s3 flex items-center justify-center text-primary"><IFolder size={16} /></span>
                <div className="flex-1 min-w-0">
                  <div className="flex items-center gap-2">
                    <span className="text-[12.5px] text-on">下载位置</span>
                    {isDefaultDir && dlDir && <span className="text-[9.5px] text-dim">默认</span>}
                  </div>
                  {dlDir ? (
                    <EllipsisPath path={dlDir} className="text-[10.5px] text-mut" />
                  ) : (
                    <div className="text-[10.5px] text-mut">读取中…</div>
                  )}
                </div>
              </div>
              {/* 按钮单独占一行：路径再长也不会把按钮挤成换行错位 */}
              <div className="flex items-center gap-2 mt-2">
                <button onClick={() => { void changeDlDir(); }} disabled={dirBusy}
                  className="h-7 px-3 rounded-(--r-ctl) bg-s4 text-[11px] text-on pressable disabled:opacity-50">
                  {dirBusy ? "处理中…" : "更改位置"}
                </button>
                {!isDefaultDir && (
                  <button onClick={() => { void restoreDlDir(); }} disabled={dirBusy}
                    className="h-7 px-3 rounded-(--r-ctl) bg-s3 text-[11px] text-mut pressable disabled:opacity-50">
                    恢复默认
                  </button>
                )}
                <span className="ml-auto text-[10px] text-dim text-right leading-snug">更改后仅对新开始的下载任务生效</span>
              </div>
            </div>

            {/* 任务列表：有任务时标题行右侧给「清除已完成记录」 */}
            <div className="px-3.5 py-2.5">
              <div className="flex items-center gap-2">
                <span className="text-[12.5px] text-on">下载任务</span>
                {download.items.length > 0 && (
                  <span className="text-[10.5px] text-mut">{download.items.length} 项{download.activeCount ? ` · ${download.activeCount} 进行中` : ""}</span>
                )}
                <button
                  onClick={() => { void download.clearDone(); toast("已清除完成记录", "ok"); }}
                  disabled={!download.items.some((it) => it.status === "done")}
                  className="ml-auto flex items-center gap-1 text-[11px] text-primary pressable disabled:opacity-40 disabled:pointer-events-none">
                  <ITrash size={12} />清除已完成记录
                </button>
              </div>

              {download.items.length === 0 ? (
                <div className="text-center text-[11px] text-dim py-6">还没有下载任务 · 播放页右侧「下载」可添加</div>
              ) : (
                <div className="mt-1.5 divide-y divide-s3">
                  {download.items.map((it) => {
                    const pct = Math.round(download.progressOf(it.id) * 100);
                    const active = it.status === "running" || it.status === "queued";
                    return (
                      <div key={it.id} className="py-2.5">
                        <div className="flex items-center gap-2">
                          <span className="text-[12px] font-semibold text-on tabular-nums">第{it.ep}集</span>
                          <span className="text-[11.5px] text-on/70 truncate flex-1 min-w-0">· {it.title || "未命名"}</span>
                          {active && (
                            <button onClick={() => { void download.cancel(it.id); }} className="shrink-0 text-[11px] text-primary pressable">取消</button>
                          )}
                          {it.status === "done" && (
                            <button onClick={() => { void download.openFolder(it.id); }} className="shrink-0 text-[11px] text-primary pressable">打开所在文件夹</button>
                          )}
                          {it.status === "failed" && (
                            <button onClick={() => {
                              void download.start(it.video_id, it.ep, it.title || "未命名");
                              toast(`正在重试第 ${it.ep} 集`, "ok");
                            }} className="shrink-0 text-[11px] text-primary pressable">重试</button>
                          )}
                        </div>

                        {/* 进度条：完成的填满并转绿，失败转红，排队/进行中用主色 */}
                        <div className="mt-1.5 h-1.5 rounded-full bg-s3 overflow-hidden">
                          <div className={`h-full rounded-full transition-all ${it.status === "done" ? "bg-mint" : it.status === "failed" ? "bg-danger" : "bg-primary"}`}
                            style={{ width: `${it.status === "done" ? 100 : Math.max(0, Math.min(100, pct))}%` }} />
                        </div>

                        <div className="flex items-center gap-2 mt-1">
                          <span className="text-[10px] text-mut">
                            {downloadStatusText(it, pct)}
                            {it.status === "done" && it.file ? " · 已保存" : ""}
                          </span>
                          <span className="text-[10px] text-dim tabular-nums">{it.status === "done" ? pct : `${pct}%`}</span>
                        </div>

                        {it.error && (
                          <div className="text-[10px] text-danger leading-relaxed mt-0.5 break-all">{it.error}</div>
                        )}
                        {it.status === "done" && it.file && (
                          <div className="text-[10px] text-dim leading-relaxed mt-0.5 break-all">{it.file}</div>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </Section>

          <Section title="本地数据">
            <div className="flex items-center gap-3 px-3.5 py-3">
              <span className="w-8 h-8 rounded-full bg-s3 flex items-center justify-center text-primary"><IHeart size={16} /></span>
              <div className="flex-1">
                <div className="text-[12.5px] text-on">本地喜欢</div>
                <div className="text-[10.5px] text-mut">{favs.length} 部收藏 · {history.length} 条观看记录</div>
              </div>
            </div>
            <button onClick={() => setClearOpen(true)} className="w-full flex items-center gap-3 px-3.5 py-3 text-left pressable">
              <span className="w-8 h-8 rounded-full bg-s3 flex items-center justify-center text-primary"><IBroom size={16} /></span>
              <div className="flex-1">
                <div className="text-[12.5px] text-on">清理缓存</div>
                <div className="text-[10.5px] text-mut">封面 / 播放缓存与本地记录</div>
              </div>
              <IChevR size={15} className="text-mut" />
            </button>
          </Section>

          <Section title="网络">
            <button onClick={() => setLineOpen(true)} className="w-full flex items-center gap-3 px-3.5 py-3 text-left pressable">
              <span className="w-8 h-8 rounded-full bg-s3 flex items-center justify-center text-primary"><IBoltF size={16} /></span>
              <div className="flex-1 min-w-0">
                <div className="text-[12.5px] text-on">线路</div>
                <div className="text-[10.5px] text-mut truncate">{lineBase ? hostOf(lineBase) : "固定线路 1（默认）"}</div>
              </div>
              <IChevR size={15} className="text-mut" />
            </button>
            <div className="flex items-center gap-3 px-3.5 py-3">
              <span className="w-8 h-8 rounded-full bg-s3 flex items-center justify-center text-primary"><ILockF size={15} /></span>
              <div className="flex-1 min-w-0">
                <div className="text-[12.5px] text-on">严格安全模式</div>
                <div className="text-[10.5px] text-mut">
                  {cliRelaxed
                    ? "已由启动参数 --no-strict 切换为兼容模式；可手动重新开启"
                    : "默认开启，防上游投毒与内网探测；若导致正文或特殊代理异常可关闭（或用 --no-strict 启动）"}
                </div>
              </div>
              <Toggle
                on={strictSecurity}
                disabled={!strictSecurityReady || securityPending}
                onChange={(on) => {
                  void setStrictSecurity(on).then(() => {
                    toast(on ? "已开启严格安全模式" : "已切换为兼容模式（关闭激进清洗与守卫）", "info");
                  }).catch(() => toast("安全设置保存失败，已保持原模式", "info"));
                }}
                label="严格安全模式"
              />
            </div>
            {/* 打不开时先点这里：把 DNS / 代理 / HTTP 结果复制给维护者 */}
            <button onClick={async () => {
              try {
                const text = JSON.stringify(await api.netDiag(), null, 2);
                logLine(`[net_diag] ${text}`);
                await navigator.clipboard?.writeText(text);
                toast("网络诊断结果已复制", "ok");
              } catch (e) {
                toast((e as Error).message || "诊断失败", "info");
              }
            }} className="w-full flex items-center gap-3 px-3.5 py-3 text-left pressable">
              <span className="w-8 h-8 rounded-full bg-s3 flex items-center justify-center text-primary"><ILink size={16} /></span>
              <div className="flex-1">
                <div className="text-[12.5px] text-on">网络诊断</div>
                <div className="text-[10.5px] text-mut">检测 DNS / 系统代理 / 官网连通性</div>
              </div>
              <IChevR size={15} className="text-mut" />
            </button>
          </Section>

          <Section title="播放诊断">
            <div className="flex items-center gap-3 px-3.5 py-3">
              <span className="w-8 h-8 rounded-full bg-s3 flex items-center justify-center text-primary"><IInfo size={16} /></span>
              <div className="flex-1 min-w-0">
                <div className="text-[12.5px] text-on">播放诊断日志</div>
                <div className="text-[10.5px] text-mut">记录点击、拖动、切页和缓冲过程；复现问题后可关闭并复制日志</div>
                {playbackLog.error && <div role="alert" className="text-[10.5px] text-danger">{playbackLog.error}</div>}
              </div>
              <Toggle label="播放诊断日志" on={playbackLog.enabled} disabled={!playbackLog.ready || playbackLog.pending}
                onChange={(on) => { void setPlaybackLog(on).then(() => toast(on ? "已开启播放诊断，请复现问题" : "已关闭播放诊断，已有日志保留", "ok")).catch(() => toast("日志设置保存失败，请重试", "info")); }} />
            </div>
            <button disabled={!playbackLog.ready || playbackLog.pending || copyingLog} onClick={async () => {
              setCopyingLog(true);
              try { await copyPlaybackLog(); toast("播放诊断日志已复制", "ok"); }
              catch (e) { toast((e as Error).message || "复制日志失败", "info"); }
              finally { setCopyingLog(false); }
            }} className="w-full flex items-center gap-3 px-3.5 py-3 text-left pressable disabled:opacity-60">
              <span className="w-8 h-8 rounded-full bg-s3 flex items-center justify-center text-primary"><ILink size={16} /></span>
              <div className="flex-1 min-w-0">
                <div className="text-[12.5px] text-on">{copyingLog ? "正在复制…" : "复制播放诊断日志"}</div>
                <div className="text-[10.5px] text-mut break-all">{playbackLog.path || "日志仅保存在本机"}</div>
              </div>
              <IChevR size={15} className="text-mut" />
            </button>
          </Section>

          <Section title="其他">
            <button onClick={checkUpdate} disabled={checking} className="w-full flex items-center gap-3 px-3.5 py-3 text-left pressable disabled:opacity-60">
              <span className="w-8 h-8 rounded-full bg-s3 flex items-center justify-center text-primary"><IRefresh size={16} /></span>
              <div className="flex-1">
                <div className="text-[12.5px] text-on">检查更新</div>
                <div className="text-[10.5px] text-mut">{checking ? "检查中…" : `当前 v${APP_VERSION} · 对比 GitHub Release`}</div>
              </div>
              <IChevR size={15} className="text-mut" />
            </button>
            <button onClick={() => setAbout(true)} className="w-full flex items-center gap-3 px-3.5 py-3 text-left pressable">
              <span className="w-8 h-8 rounded-full bg-s3 flex items-center justify-center text-primary"><IInfo size={16} /></span>
              <div className="flex-1">
                <div className="text-[12.5px] text-on">关于 HGhub</div>
                <div className="text-[10.5px] text-mut">版本 {APP_VERSION} · 仅限非商业使用</div>
              </div>
              <IChevR size={15} className="text-mut" />
            </button>
          </Section>

          <div className="text-center text-[10px] text-dim mt-5">HGhub {APP_VERSION} · {platform === "android" ? "Android" : platform === "ios" ? "iOS" : platform === "macos" ? "macOS" : platform === "linux" ? "Linux" : "Windows"} 客户端</div>
        </div>
      </div>

      <LinePicker open={lineOpen} onClose={() => { setLineOpen(false); readLine(); }} />

      <Modal open={about} onClose={() => setAbout(false)} width={392}>
        <div className="p-5">
          <div className="flex items-center gap-3">
            <span className="w-11 h-11 rounded-(--r-sm) brand-grad glow-neon flex items-center justify-center text-on-primary text-[17px] font-black">H</span>
            <div>
              <div className="text-[16px] font-bold text-on leading-tight">HGhub</div>
              <div className="text-[11px] text-mut mt-0.5">黄果短剧 · 第三方客户端 v{APP_VERSION}</div>
            </div>
          </div>

          <p className="text-[12px] text-on/70 leading-relaxed mt-4">
            基于 Rust + Tauri 2 构建的跨平台客户端，支持 Windows、macOS、Android 与 Linux。
            界面遵循 Fluent 设计语言，播放器采用沉浸式竖屏信息流。
          </p>

          <div className="mt-4 rounded-(--r-sm) bg-s3/60 p-3 text-[11px] text-mut leading-relaxed">
            本项目仅供学习与交流，所有内容均来自上游站点，客户端不存储、不分发任何视频内容。
            请于 24 小时内删除相关资源，并支持正版。
          </div>

          <div className="mt-4 divide-y divide-s3">
            <button onClick={() => { navigator.clipboard?.writeText("https://github.com/Minireel/HGhub").then(() => toast("仓库地址已复制", "ok")).catch(() => {}); }}
              className="w-full flex items-center gap-2 py-2.5 text-left pressable">
              <ILink size={15} className="text-mut" />
              <span className="text-[12px] text-on/85">github.com/Minireel/HGhub</span>
              <span className="ml-auto text-[10.5px] text-primary">复制</span>
            </button>
            <button onClick={() => { navigator.clipboard?.writeText("https://huangguoai.com").then(() => toast("站点地址已复制", "ok")).catch(() => {}); }}
              className="w-full flex items-center gap-2 py-2.5 text-left pressable">
              <ILink size={15} className="text-mut" />
              <span className="text-[12px] text-on/85">huangguoai.com</span>
              <span className="ml-auto text-[10.5px] text-primary">复制</span>
            </button>
            <div className="flex items-center gap-2 py-2.5">
              <IInfo size={15} className="text-mut" />
              <span className="text-[12px] text-on/85">PolyForm Noncommercial 1.0.0</span>
              <span className="ml-auto text-[10.5px] text-mut">仅限非商业</span>
            </div>
          </div>

          <button onClick={() => setAbout(false)} className="mt-4 w-full h-9 rounded-(--r-ctl) bg-s3 text-[12.5px] text-on pressable">知道了</button>
        </div>
      </Modal>

      <Modal open={clearOpen} onClose={() => setClearOpen(false)} width={330}>
        <div className="p-5">
          <div className="text-[14.5px] font-bold text-on">清理缓存</div>
          <p className="text-[12px] text-mut leading-relaxed mt-2">
            只清除封面与播放列表缓存（解密图 / m3u8）。收藏、观看记录、搜索历史与登录状态都会保留。
          </p>
          <div className="flex gap-2 mt-5">
            <button onClick={() => setClearOpen(false)} className="flex-1 h-9 rounded-(--r-ctl) bg-s3 text-[12.5px] text-on/80 pressable">取消</button>
            <button disabled={clearing} onClick={async () => {
              setClearing(true);
              try { await api.clearCache(); } catch { /* 忽略 */ }
              setClearing(false);
              setClearOpen(false);
              toast("缓存已清理", "ok");
            }} className="flex-1 h-9 rounded-(--r-ctl) bg-primary text-[12.5px] font-semibold text-on-primary pressable disabled:opacity-60">
              {clearing ? "清理中…" : "确定清理"}
            </button>
          </div>
        </div>
      </Modal>

      <Modal open={!!update?.has_update} onClose={() => setUpdate(null)} width={392}>
        <div className="p-5">
          <div className="text-[15px] font-bold text-on">发现新版本</div>
          <p className="text-[11.5px] text-mut mt-1.5">
            v{update?.current} → <b className="text-on">v{update?.latest}</b>
            {update?.published_at ? ` · ${update.published_at.slice(0, 10)}` : ""}
          </p>
          {!!update?.notes && (
            <div className="mt-3 max-h-[180px] scroll-y rounded-(--r-sm) bg-s2 p-3 text-[11px] text-mut whitespace-pre-wrap leading-relaxed">{update.notes}</div>
          )}
          <div className="flex gap-2 mt-4">
            <button onClick={() => setUpdate(null)} className="flex-1 h-9 rounded-(--r-ctl) bg-s3 text-[12.5px] text-on/80 pressable">稍后</button>
            <button onClick={() => {
              if (!update) return;
              api.openUrl(update.url).catch(() => {
                navigator.clipboard?.writeText(update.url).then(() => toast("下载地址已复制", "ok")).catch(() => {});
              });
            }} className="flex-1 h-9 rounded-(--r-ctl) bg-primary text-[12.5px] font-semibold text-on-primary pressable">前往下载</button>
          </div>
          <div className="text-[10px] text-dim mt-2.5 break-all">{update?.url}</div>
        </div>
      </Modal>
    </div>
  );
}
