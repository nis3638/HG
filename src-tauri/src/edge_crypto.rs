//! dx150-edge-v1 加密传输层。
//!
//! 上游已下线旧的 `POST /api/edge/request` 明文信封接口（返回 503「接口已停用」），
//! 改用 4 个按用途拆分的加密端点：
//!   user / playback / public / dynamic  →  `POST /api/<scope>/request`
//!
//! 协议（对齐官网 `edge-api-crypto.js`）：
//! 1. 握手：发送 `{v:1,type:"hello",client_pub:<b64url(未压缩 P-256 公钥)>}`；
//!    服务端回 `{v,type:"hello",kid,sid,site,server_pub,salt,server_time,expires_at}`。
//! 2. ECDH(P-256) 共享密钥 → HKDF-SHA256(salt, info) 派生两把 AES-256-GCM 密钥：
//!    info = "dx150-edge-v1\n<scope>\n<site>\n<kid>\n<sid>\n<req|res>"。
//! 3. 每次调用 `sequence += 1`；nonce 为 12 字节（末 4 字节大端写 sequence）；
//!    AAD = "<info>\n<req|res>\n<sequence>\n<timestamp>"。
//! 4. 明文包体 `{request:{method,path,body(b64),content_type}, authorization?}`，
//!    响应解密后为 `{status,headers,body(b64)}`（body 是业务 JSON 原文）。

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL};
use base64::Engine;
use hkdf::Hkdf;
use once_cell::sync::Lazy;
use p256::ecdh::EphemeralSecret;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::PublicKey;
use rand::rngs::OsRng;
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const PROTOCOL: &str = "dx150-edge-v1";
const MAX_SEQUENCE: u32 = 16384;
/// 会话在到期前 5 秒视为不可用（与官网一致）。
const EXPIRY_MARGIN_SECS: i64 = 5;

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Clone)]
struct Session {
    info: String,
    kid: String,
    sid: String,
    req_key: [u8; 32],
    res_key: [u8; 32],
    clock_offset: i64,
    expires_at: i64,
    sequence: u32,
}

/// 握手进行中的占位；避免同一 (base, scope) 并发重复握手。
static SESSIONS: Lazy<Mutex<HashMap<String, Session>>> = Lazy::new(|| Mutex::new(HashMap::new()));

pub struct EdgeResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl EdgeResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(|s| s.as_str())
    }
}

fn nonce_bytes(sequence: u32) -> [u8; 12] {
    let mut out = [0u8; 12];
    out[8..12].copy_from_slice(&sequence.to_be_bytes());
    out
}

fn aad(info: &str, direction: &str, sequence: u32, timestamp: i64) -> Vec<u8> {
    format!("{info}\n{direction}\n{sequence}\n{timestamp}").into_bytes()
}

fn derive_key(shared: &[u8], salt: &[u8], info: &str) -> Result<[u8; 32], String> {
    let hkdf = Hkdf::<Sha256>::new(Some(salt), shared);
    let mut okm = [0u8; 32];
    hkdf.expand(info.as_bytes(), &mut okm)
        .map_err(|_| "加密密钥派生失败".to_string())?;
    Ok(okm)
}

fn encrypt(key: &[u8; 32], sequence: u32, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| "加密密钥无效".to_string())?;
    let nonce = nonce_bytes(sequence);
    cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload { msg: plaintext, aad },
        )
        .map_err(|_| "请求加密失败".to_string())
}

fn decrypt(key: &[u8; 32], sequence: u32, aad: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| "加密密钥无效".to_string())?;
    let nonce = nonce_bytes(sequence);
    cipher
        .decrypt(
            Nonce::from_slice(&nonce),
            Payload { msg: ciphertext, aad },
        )
        .map_err(|_| "响应解密失败".to_string())
}

async fn open_session(
    client: &reqwest::Client,
    base: &str,
    scope: &str,
) -> Result<Session, String> {
    let secret = EphemeralSecret::random(&mut OsRng);
    let client_pub = secret.public_key().to_encoded_point(false);
    let hello_req = json!({
        "v": 1,
        "type": "hello",
        "client_pub": B64_URL.encode(client_pub.as_bytes()),
    });
    let url = format!("{base}/api/{scope}/request");
    let resp = client
        .post(&url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&hello_req)
        .send()
        .await
        .map_err(|e| format!("加密握手网络错误: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("加密握手响应读取失败: {e}"))?;
    if !status.is_success() {
        return Err(format!("加密握手失败 HTTP {status}"));
    }
    let hello: Value = serde_json::from_str(&text)
        .map_err(|e| format!("加密握手响应解析失败: {e}"))?;
    validate_hello(&hello)?;

    let get_str = |k: &str| -> Result<String, String> {
        hello
            .get(k)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "加密握手响应无效".to_string())
    };
    let server_pub_raw = B64_URL
        .decode(get_str("server_pub")?)
        .map_err(|_| "加密握手响应无效".to_string())?;
    let server_pub =
        PublicKey::from_sec1_bytes(&server_pub_raw).map_err(|_| "加密握手响应无效".to_string())?;
    let salt = B64_URL
        .decode(get_str("salt")?)
        .map_err(|_| "加密握手响应无效".to_string())?;
    if salt.len() != 32 {
        return Err("加密握手响应无效".to_string());
    }
    let shared = secret.diffie_hellman(&server_pub);
    let shared_bytes = shared.raw_secret_bytes();

    let kid = get_str("kid")?;
    let sid = get_str("sid")?;
    let site = get_str("site")?;
    let info = [PROTOCOL, scope, site.as_str(), kid.as_str(), sid.as_str()].join("\n");
    let req_key = derive_key(shared_bytes.as_slice(), &salt, &format!("{info}\nreq"))?;
    let res_key = derive_key(shared_bytes.as_slice(), &salt, &format!("{info}\nres"))?;

    let server_time = hello.get("server_time").and_then(Value::as_i64).unwrap_or(0);
    let expires_at = hello.get("expires_at").and_then(Value::as_i64).unwrap_or(0);
    let local = now_secs();
    let ttl = expires_at - server_time;

    Ok(Session {
        info,
        kid,
        sid,
        req_key,
        res_key,
        clock_offset: server_time - local,
        expires_at: local + ttl,
        sequence: 0,
    })
}

fn validate_hello(hello: &Value) -> Result<(), String> {
    let invalid = || "加密握手响应无效".to_string();
    if hello.get("v").and_then(Value::as_i64) != Some(1) {
        return Err(invalid());
    }
    if hello.get("type").and_then(Value::as_str) != Some("hello") {
        return Err(invalid());
    }
    for key in ["kid", "sid", "site", "server_pub", "salt"] {
        if hello.get(key).and_then(Value::as_str).is_none() {
            return Err(invalid());
        }
    }
    let server_time = hello.get("server_time").and_then(Value::as_i64).ok_or_else(invalid)?;
    let expires_at = hello.get("expires_at").and_then(Value::as_i64).ok_or_else(invalid)?;
    if expires_at <= server_time || expires_at - server_time > 600 {
        return Err(invalid());
    }
    Ok(())
}

fn valid_session(session: &Session) -> bool {
    session.expires_at > now_secs() + EXPIRY_MARGIN_SECS && session.sequence < MAX_SEQUENCE
}

fn invalidate(base: &str, scope: &str) {
    if let Ok(mut map) = SESSIONS.lock() {
        map.remove(&session_key(base, scope));
    }
}

fn session_key(base: &str, scope: &str) -> String {
    format!("{base}|{scope}")
}

/// 取一个可用会话，并把 sequence 推进到本次调用用的值。
async fn next_ticket(
    client: &reqwest::Client,
    base: &str,
    scope: &str,
) -> Result<(Session, u32), String> {
    // 先尝试复用；命中就直接推进序号（不 await，锁很快释放）。
    {
        let mut map = SESSIONS.lock().map_err(|_| "会话锁失败".to_string())?;
        if let Some(session) = map.get_mut(&session_key(base, scope)) {
            if valid_session(session) {
                session.sequence += 1;
                return Ok((session.clone(), session.sequence));
            }
        }
    }
    // 需要新握手：不持锁 await，避免阻塞其它 scope；握手完再插入。
    let fresh = open_session(client, base, scope).await?;
    let mut map = SESSIONS.lock().map_err(|_| "会话锁失败".to_string())?;
    let key = session_key(base, scope);
    // 如果并发期间别的任务已经建好且可用，直接复用它的会话。
    if let Some(session) = map.get_mut(&key) {
        if valid_session(session) {
            session.sequence += 1;
            return Ok((session.clone(), session.sequence));
        }
    }
    let mut session = fresh;
    session.sequence = 1;
    let ticket = session.sequence;
    if map.len() >= 64 {
        map.clear();
    }
    map.insert(key, session.clone());
    Ok((session, ticket))
}

/// 通过加密通道发起一次业务请求。
#[allow(clippy::too_many_arguments)]
pub async fn call(
    client: &reqwest::Client,
    base: &str,
    scope: &str,
    method: &str,
    path: &str,
    body_b64: &str,
    content_type: &str,
    token: Option<&str>,
) -> Result<EdgeResponse, String> {
    let mut last = String::from("加密接口请求失败");
    for attempt in 0..2 {
        let (session, sequence) = next_ticket(client, base, scope).await?;
        match send_once(
            client,
            base,
            scope,
            &session,
            sequence,
            method,
            path,
            body_b64,
            content_type,
            token,
        )
        .await
        {
            Ok(resp) => return Ok(resp),
            Err(e) => {
                last = e;
                // 会话过期/被踢：清掉缓存，重新握手再试一次。
                if last.contains("session_expired") && attempt == 0 {
                    invalidate(base, scope);
                    continue;
                }
                return Err(last);
            }
        }
    }
    Err(last)
}

#[allow(clippy::too_many_arguments)]
async fn send_once(
    client: &reqwest::Client,
    base: &str,
    scope: &str,
    session: &Session,
    sequence: u32,
    method: &str,
    path: &str,
    body_b64: &str,
    content_type: &str,
    token: Option<&str>,
) -> Result<EdgeResponse, String> {
    let timestamp = now_secs() + session.clock_offset;
    let mut packet = json!({
        "request": {
            "method": method,
            "path": path,
            "body": body_b64,
            "content_type": content_type,
        }
    });
    if scope != "public" {
        if let Some(t) = token {
            if !t.is_empty() {
                packet["authorization"] = json!(format!("Bearer {t}"));
            }
        }
    }
    let plaintext = serde_json::to_vec(&packet).map_err(|e| format!("请求序列化失败: {e}"))?;
    let req_aad = aad(&session.info, "req", sequence, timestamp);
    let ciphertext = encrypt(&session.req_key, sequence, &req_aad, &plaintext)?;

    let body = json!({
        "v": 1,
        "type": "call",
        "kid": session.kid,
        "sid": session.sid,
        "seq": sequence,
        "ts": timestamp,
        "ciphertext": B64_URL.encode(&ciphertext),
    });
    let url = format!("{base}/api/{scope}/request");
    let resp = client
        .post(&url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("加密接口网络错误: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("加密接口响应读取失败: {e}"))?;
    if !status.is_success() {
        return Err(format!("HTTP {status}: {}", text.chars().take(160).collect::<String>()));
    }
    let result: Value =
        serde_json::from_str(&text).map_err(|e| format!("加密接口响应解析失败: {e}"))?;
    let ok = result.get("v").and_then(Value::as_i64) == Some(1)
        && result.get("type").and_then(Value::as_str) == Some("result")
        && result.get("sid").and_then(Value::as_str) == Some(session.sid.as_str())
        && result.get("kid").and_then(Value::as_str) == Some(session.kid.as_str())
        && result.get("seq").and_then(Value::as_i64) == Some(sequence as i64)
        && result.get("ts").and_then(Value::as_i64) == Some(timestamp);
    if !ok {
        return Err("加密接口响应不匹配".to_string());
    }
    let payload = result
        .get("ciphertext")
        .and_then(Value::as_str)
        .ok_or_else(|| "加密接口响应无效".to_string())?;
    let raw = B64_URL
        .decode(payload)
        .map_err(|_| "加密接口响应无效".to_string())?;
    let res_aad = aad(&session.info, "res", sequence, timestamp);
    let plaintext = decrypt(&session.res_key, sequence, &res_aad, &raw)?;
    let inner: Value =
        serde_json::from_slice(&plaintext).map_err(|e| format!("加密接口响应格式无效: {e}"))?;

    let inner_status = inner
        .get("status")
        .and_then(Value::as_i64)
        .filter(|s| (100..=599).contains(s))
        .ok_or_else(|| "加密接口响应格式无效".to_string())? as u16;

    let mut headers = HashMap::new();
    if let Some(Value::Object(map)) = inner.get("headers") {
        for (name, values) in map {
            let joined = match values {
                Value::Array(items) => items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", "),
                Value::String(s) => s.clone(),
                _ => continue,
            };
            headers.insert(name.to_ascii_lowercase(), joined);
        }
    }

    let body_bytes = match inner.get("body").and_then(Value::as_str) {
        Some(b) if !b.is_empty() => B64_STD
            .decode(b)
            .map_err(|_| "加密接口响应体无效".to_string())?,
        _ => Vec::new(),
    };

    Ok(EdgeResponse {
        status: inner_status,
        headers,
        body: body_bytes,
    })
}
