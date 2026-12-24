//! Authentication service: dependency-free HS256 JWT, HttpOnly cookies and
//! server-side refresh-token revocation. Never touches HTTP response types
//! beyond producing header values — handlers own the transport.
use crate::config::Config;
use crate::error::{ApiError, ApiResult};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    sync::{Mutex, RwLock},
    time::{Duration, Instant},
};
use crate::ids;

pub const ACCESS_COOKIE: &str = "sb_session";
pub const REFRESH_COOKIE: &str = "sb_refresh";

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenType {
    Access,
    Refresh,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,
    pub exp: i64,
    pub iat: i64,
    pub typ: TokenType,
    pub jti: String,
    /// Bumped on every password change; tokens minted before the change carry
    /// an older value and are rejected, so changing the password signs out
    /// every other session.
    #[serde(default)]
    pub pwd_ver: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Session {
    pub username: String,
    pub mode: String,
    pub expires_at: i64,
}

/// Effective admin credential. `SB_ADMIN_PASSWORD` stays the bootstrap value;
/// once the user changes the password in the panel, a salted PBKDF2 hash in
/// `data/auth.json` takes precedence and survives restarts.
enum Credential {
    Plain(String),
    Pbkdf2 {
        iterations: u32,
        salt: Vec<u8>,
        hash: Vec<u8>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredCredential {
    scheme: String,
    iterations: u32,
    salt: String,
    hash: String,
    #[serde(default)]
    ver: u64,
}

const CRED_SCHEME: &str = "pbkdf2-sha256";
const CRED_ITERATIONS: u32 = 100_000;

fn load_credential(path: &Path, env_password: &str) -> (Credential, u64) {
    if let Ok(text) = std::fs::read_to_string(path) {
        if let Ok(stored) = serde_json::from_str::<StoredCredential>(&text) {
            if stored.scheme == CRED_SCHEME && stored.iterations >= 1_000 {
                if let (Some(salt), Some(hash)) = (hex_decode(&stored.salt), hex_decode(&stored.hash)) {
                    if salt.len() >= 8 && hash.len() >= 16 {
                        return (
                            Credential::Pbkdf2 {
                                iterations: stored.iterations,
                                salt,
                                hash,
                            },
                            stored.ver,
                        );
                    }
                }
            }
        }
    }
    (Credential::Plain(env_password.to_string()), 0)
}

pub struct AuthService {
    secret: Vec<u8>,
    cfg: Config,
    revoked: Mutex<HashSet<String>>,
    cred: RwLock<Credential>,
    cred_path: PathBuf,
    pwd_ver: AtomicU64,
}

impl AuthService {
    pub fn new(cfg: &Config) -> Self {
        let cred_path = cfg.data_dir.join("auth.json");
        let (cred, ver) = load_credential(&cred_path, &cfg.admin_password);
        Self {
            secret: cfg.jwt_secret.clone(),
            cfg: cfg.clone(),
            revoked: Mutex::new(HashSet::new()),
            cred: RwLock::new(cred),
            cred_path,
            pwd_ver: AtomicU64::new(ver),
        }
    }

    fn b64(data: &[u8]) -> String {
        URL_SAFE_NO_PAD.encode(data)
    }

    fn sign(&self, input: &str) -> Result<String, ApiError> {
        let mut mac = HmacSha256::new_from_slice(&self.secret)
            .map_err(|e| ApiError::internal("invalid signing key").caused_by(e))?;
        mac.update(input.as_bytes());
        Ok(Self::b64(&mac.finalize().into_bytes()))
    }

    fn issue(&self, sub: &str, typ: TokenType, ttl: i64) -> Result<(String, Claims), ApiError> {
        let now = chrono::Utc::now().timestamp();
        let claims = Claims {
            sub: sub.to_string(),
            iat: now,
            exp: now + ttl,
            typ,
            jti: ids::simple(),
            pwd_ver: self.pwd_ver.load(Ordering::Relaxed),
        };
        let header = Self::b64(br#"{"alg":"HS256","typ":"JWT"}"#);
        let payload = Self::b64(
            &serde_json::to_vec(&claims)
                .map_err(|e| ApiError::internal("cannot encode claims").caused_by(e))?,
        );
        let input = format!("{header}.{payload}");
        let signature = self.sign(&input)?;
        Ok((format!("{input}.{signature}"), claims))
    }

    pub fn issue_pair(&self, sub: &str) -> Result<(String, String, Session), ApiError> {
        let (access, ac) = self.issue(sub, TokenType::Access, self.cfg.access_ttl_secs)?;
        let (refresh, _) = self.issue(sub, TokenType::Refresh, self.cfg.refresh_ttl_secs)?;
        Ok((
            access,
            refresh,
            Session {
                username: sub.to_string(),
                mode: self.cfg.mode.as_str().to_string(),
                expires_at: ac.exp,
            },
        ))
    }

    pub fn verify(&self, token: &str, expected: TokenType) -> ApiResult<Claims> {
        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() != 3 {
            return Err(ApiError::unauthorized("Malformed token"));
        }
        let input = format!("{}.{}", parts[0], parts[1]);
        let expected_sig = self.sign(&input)?;
        // Constant-time-ish comparison without pulling in a subtle crate.
        let a = expected_sig.as_bytes();
        let b = parts[2].as_bytes();
        if a.len() != b.len() || a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) != 0 {
            return Err(ApiError::unauthorized("Invalid token signature"));
        }
        let raw = URL_SAFE_NO_PAD
            .decode(parts[1])
            .map_err(|_| ApiError::unauthorized("Invalid token payload"))?;
        let claims: Claims = serde_json::from_slice(&raw)
            .map_err(|_| ApiError::unauthorized("Invalid token payload"))?;
        if claims.typ != expected {
            return Err(ApiError::unauthorized("Wrong token type"));
        }
        if claims.exp <= chrono::Utc::now().timestamp() {
            return Err(ApiError::unauthorized("Token expired"));
        }
        if claims.pwd_ver != self.pwd_ver.load(Ordering::Relaxed) {
            return Err(ApiError::unauthorized("Password changed; sign in again"));
        }
        if expected == TokenType::Refresh && self.is_revoked(&claims.jti) {
            return Err(ApiError::unauthorized("Refresh token has been revoked"));
        }
        Ok(claims)
    }

    /// Rotate: revoke the presented refresh token, issue a fresh pair.
    pub fn rotate(&self, refresh_token: &str) -> Result<(String, String, Session), ApiError> {
        let claims = self.verify(refresh_token, TokenType::Refresh)?;
        self.revoke(&claims.jti);
        self.issue_pair(&claims.sub)
    }

    pub fn revoke(&self, jti: &str) {
        if let Ok(mut set) = self.revoked.lock() {
            set.insert(jti.to_string());
        }
    }

    fn is_revoked(&self, jti: &str) -> bool {
        self.revoked
            .lock()
            .map(|s| s.contains(jti))
            .unwrap_or(false)
    }

    pub fn revoke_refresh_token(&self, token: Option<&str>) {
        if let Some(t) = token {
            if let Ok(c) = self.verify(t, TokenType::Refresh) {
                self.revoke(&c.jti);
            }
        }
    }

    pub fn check_credentials(&self, user: &str, password: &str) -> bool {
        let u_ok = const_eq(user.as_bytes(), self.cfg.admin_user.as_bytes());
        let p_ok = self.check_password(password);
        u_ok & p_ok
    }

    pub fn check_password(&self, password: &str) -> bool {
        let Ok(cred) = self.cred.read() else {
            return false;
        };
        match &*cred {
            Credential::Plain(expected) => const_eq(password.as_bytes(), expected.as_bytes()),
            Credential::Pbkdf2 { iterations, salt, hash } => {
                let got = pbkdf2_sha256(password.as_bytes(), salt, *iterations, hash.len());
                const_eq(&got, hash)
            }
        }
    }

    /// True only while the effective password is still the documented dev
    /// default (no stored hash, env untouched). Drives the login error hint.
    pub fn uses_default_password(&self) -> bool {
        match self.cred.read() {
            Ok(cred) => matches!(&*cred, Credential::Plain(p) if p == crate::config::DEFAULT_ADMIN_PASSWORD),
            Err(_) => false,
        }
    }

    /// Verify `current`, validate `new`, persist a salted hash and bump the
    /// token generation so every previously issued token stops verifying.
    pub fn change_password(&self, current: &str, new: &str) -> ApiResult<()> {
        if !self.check_password(current) {
            return Err(ApiError::bad_request("当前密码不正确"));
        }
        let len = new.chars().count();
        if len < 8 {
            return Err(ApiError::validation("新密码至少需要 8 个字符"));
        }
        if len > 128 {
            return Err(ApiError::validation("新密码过长（最多 128 个字符）"));
        }
        if new == current {
            return Err(ApiError::validation("新密码不能与当前密码相同"));
        }
        if new == crate::config::DEFAULT_ADMIN_PASSWORD {
            return Err(ApiError::validation("新密码不能使用默认密码"));
        }
        let salt = random_salt();
        let hash = pbkdf2_sha256(new.as_bytes(), &salt, CRED_ITERATIONS, 32);
        let ver = self.pwd_ver.load(Ordering::Relaxed) + 1;
        let stored = StoredCredential {
            scheme: CRED_SCHEME.to_string(),
            iterations: CRED_ITERATIONS,
            salt: hex_encode(&salt),
            hash: hex_encode(&hash),
            ver,
        };
        let body = serde_json::to_string_pretty(&stored)
            .map_err(|e| ApiError::internal("无法序列化凭据").caused_by(e))?;
        if let Some(parent) = self.cred_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        crate::platform::atomic_write(&self.cred_path, &body)
            .map_err(|e| ApiError::internal("保存新密码失败").caused_by(e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.cred_path, std::fs::Permissions::from_mode(0o600));
        }
        if let Ok(mut cred) = self.cred.write() {
            *cred = Credential::Pbkdf2 {
                iterations: CRED_ITERATIONS,
                salt,
                hash,
            };
        }
        self.pwd_ver.store(ver, Ordering::Relaxed);
        Ok(())
    }

    /// Session-scoped cookies: no `Max-Age`/`Expires`, so the browser drops
    /// both tokens when it closes and the next visit requires signing in.
    /// The JWT `exp` still caps how long each token is accepted server-side.
    pub fn cookie_values(&self, access: &str, refresh: &str) -> Vec<(String, String)> {
        vec![
            (
                ACCESS_COOKIE.to_string(),
                self.build_cookie(ACCESS_COOKIE, access, None),
            ),
            (
                REFRESH_COOKIE.to_string(),
                self.build_cookie(REFRESH_COOKIE, refresh, None),
            ),
        ]
    }

    pub fn cleared_cookies(&self) -> Vec<String> {
        [
            ACCESS_COOKIE,
            REFRESH_COOKIE,
        ]
        .iter()
        .map(|name| self.build_cookie(name, "", Some(0)))
        .collect()
    }

    fn build_cookie(&self, name: &str, value: &str, max_age: Option<i64>) -> String {
        let secure = if self.cfg.secure_cookies { "; Secure" } else { "" };
        let max_age = max_age
            .map(|secs| format!("; Max-Age={secs}"))
            .unwrap_or_default();
        format!(
            "{name}={value}; Path=/; HttpOnly; SameSite=Lax{max_age}{secure}"
        )
    }
}

/// PBKDF2-HMAC-SHA256 (RFC 8018) — dependency-free, built on the `hmac` and
/// `sha2` crates already used for JWT signing.
fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32, out_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(out_len);
    let mut block = 1u32;
    while out.len() < out_len {
        let mut mac = HmacSha256::new_from_slice(password).expect("HMAC accepts any key length");
        mac.update(salt);
        mac.update(&block.to_be_bytes());
        let mut u = mac.finalize().into_bytes();
        let mut t = u;
        for _ in 1..iterations {
            let mut mac = HmacSha256::new_from_slice(password).expect("HMAC accepts any key length");
            mac.update(&u);
            u = mac.finalize().into_bytes();
            for (dst, src) in t.iter_mut().zip(u.iter()) {
                *dst ^= *src;
            }
        }
        out.extend_from_slice(&t);
        block += 1;
    }
    out.truncate(out_len);
    out
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    if b.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 2);
    for i in (0..b.len()).step_by(2) {
        let hi = (b[i] as char).to_digit(16)?;
        let lo = (b[i + 1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

/// 16 random bytes for a password salt. Salts are not secrets; uniqueness is
/// what matters, so `/dev/urandom` is preferred and the opaque id generator is
/// an acceptable fallback on platforms without it.
fn random_salt() -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::io::Read;
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            let mut buf = [0u8; 16];
            if f.read_exact(&mut buf).is_ok() {
                return buf.to_vec();
            }
        }
    }
    let a = ids::simple();
    let b = ids::simple();
    hex_decode(&format!("{a}{b}")).unwrap_or_else(|| a.into_bytes())
}

fn const_eq(a: &[u8], b: &[u8]) -> bool {
    let max = a.len().max(b.len());
    let mut diff = (a.len() ^ b.len()) as u8;
    for i in 0..max {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff == 0
}

/// Read a single cookie value from a `Cookie` header.
pub fn cookie_value(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(axum::http::header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let mut it = part.trim().splitn(2, '=');
        if let (Some(k), Some(v)) = (it.next(), it.next()) {
            if k.trim() == name {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// In-memory sliding-window limiter for the public login endpoint.
pub struct RateLimiter {
    limit: usize,
    window: Duration,
    hits: Mutex<HashMap<IpAddr, Vec<Instant>>>,
}

impl RateLimiter {
    pub fn new(limit: usize, window_secs: u64) -> Self {
        Self {
            limit,
            window: Duration::from_secs(window_secs),
            hits: Mutex::new(HashMap::new()),
        }
    }

    pub fn allow(&self, ip: IpAddr) -> bool {
        let Ok(mut map) = self.hits.lock() else {
            return true;
        };
        let now = Instant::now();
        let entry = map.entry(ip).or_default();
        entry.retain(|t| now.duration_since(*t) < self.window);
        if entry.len() >= self.limit {
            return false;
        }
        entry.push(now);
        true
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pbkdf2_matches_rfc_vector() {
        let out = pbkdf2_sha256(b"password", b"salt", 1, 32);
        assert_eq!(hex_encode(&out), "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b");
        let out2 = pbkdf2_sha256(b"password", b"salt", 2, 32);
        assert_eq!(hex_encode(&out2), "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43");
    }

    #[test]
    fn hex_round_trips() {
        let bytes = [0u8, 1, 15, 16, 127, 128, 255];
        assert_eq!(hex_decode(&hex_encode(&bytes)).unwrap(), bytes);
        assert!(hex_decode("abc").is_none());
        assert!(hex_decode("zz").is_none());
    }

    fn test_cfg(dir: &std::path::Path) -> Config {
        let (mut cfg, _) = crate::config::load().expect("config loads");
        cfg.data_dir = dir.to_path_buf();
        cfg.admin_password = "initial-secret".into();
        cfg
    }

    #[test]
    fn change_password_persists_hash_and_bumps_ver() {
        let dir = std::env::temp_dir().join(format!("sb-auth-{}", ids::simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = test_cfg(&dir);
        let svc = AuthService::new(&cfg);
        assert!(svc.check_credentials("admin", "initial-secret"));
        assert!(!svc.uses_default_password());

        assert!(svc.change_password("wrong", "new-secret-1").is_err());
        assert!(svc.change_password("initial-secret", "short").is_err());
        assert!(svc.change_password("initial-secret", "initial-secret").is_err());
        assert!(svc.change_password("initial-secret", "password").is_err());

        let (access, _refresh, _) = svc.issue_pair("admin").unwrap();
        svc.change_password("initial-secret", "new-secret-1").unwrap();
        assert!(svc.check_credentials("admin", "new-secret-1"));
        assert!(!svc.check_credentials("admin", "initial-secret"));
        // Old tokens are rejected after the change.
        assert!(svc.verify(&access, TokenType::Access).is_err());

        // File holds a hash, never the plaintext; a fresh service loads it.
        let raw = std::fs::read_to_string(dir.join("auth.json")).unwrap();
        assert!(!raw.contains("new-secret-1"));
        let reopened = AuthService::new(&cfg);
        assert!(reopened.check_credentials("admin", "new-secret-1"));
        assert!(!reopened.check_credentials("admin", "initial-secret"));
        let (access2, _, _) = reopened.issue_pair("admin").unwrap();
        assert!(reopened.verify(&access2, TokenType::Access).is_ok());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auth_cookies_are_session_scoped() {
        let dir = std::env::temp_dir().join(format!("sb-auth-{}", ids::simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = test_cfg(&dir);
        let svc = AuthService::new(&cfg);
        let (access, refresh, _) = svc.issue_pair("admin").unwrap();

        let cookies = svc.cookie_values(&access, &refresh);
        assert_eq!(cookies.len(), 2);
        for (name, value) in &cookies {
            assert!(value.starts_with(&format!("{name}=")));
            assert!(value.contains("Path=/"));
            assert!(value.contains("HttpOnly"));
            assert!(value.contains("SameSite=Lax"));
            // No Max-Age / Expires => browser-session cookie.
            assert!(!value.contains("Max-Age"), "unexpected Max-Age in {value}");
            assert!(!value.contains("Expires"), "unexpected Expires in {value}");
        }
        for cleared in svc.cleared_cookies() {
            assert!(cleared.contains("Max-Age=0"), "not cleared: {cleared}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_credential_file_falls_back_to_env() {
        let dir = std::env::temp_dir().join(format!("sb-auth-{}", ids::simple()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("auth.json"), "{not json").unwrap();
        let cfg = test_cfg(&dir);
        let svc = AuthService::new(&cfg);
        assert!(svc.check_credentials("admin", "initial-secret"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
