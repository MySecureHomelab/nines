//! 2FA TOTP (RFC 6238 : HMAC-SHA1, 30 s, 6 chiffres) et challenges de login.
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use sqlx::MySqlPool;

use crate::auth::{AuthUser, random_hex, token_hash};
use crate::crypto;
use crate::error::{ApiError, ApiResult};

const B32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

pub fn base32_encode(data: &[u8]) -> String {
    let mut out = String::new();
    let (mut buf, mut bits) = (0u32, 0u32);
    for &b in data {
        buf = (buf << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            out.push(B32[((buf >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        out.push(B32[((buf << (5 - bits)) & 31) as usize] as char);
    }
    out
}

pub fn base32_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut buf, mut bits) = (0u32, 0u32);
    for c in s.chars().filter(|c| !matches!(c, '=' | ' ')) {
        let v = B32
            .iter()
            .position(|&x| x as char == c.to_ascii_uppercase())? as u32;
        buf = (buf << 5) | v;
        bits += 5;
        if bits >= 8 {
            out.push((buf >> (bits - 8)) as u8);
            bits -= 8;
        }
    }
    Some(out)
}

fn code_at(secret: &[u8], counter: u64) -> u32 {
    let mut mac = Hmac::<Sha1>::new_from_slice(secret).expect("hmac accepts any key length");
    mac.update(&counter.to_be_bytes());
    let h = mac.finalize().into_bytes();
    let off = (h[h.len() - 1] & 0x0f) as usize;
    let bin = u32::from_be_bytes([h[off] & 0x7f, h[off + 1], h[off + 2], h[off + 3]]);
    bin % 1_000_000
}

/// Accepte le code de la fenêtre courante ±1 (dérive d'horloge de 30 s).
pub fn verify_code(secret_b32: &str, code: &str, unix: u64) -> bool {
    let code = code.trim().replace(' ', "");
    let (Some(secret), Ok(code)) = (base32_decode(secret_b32), code.parse::<u32>()) else {
        return false;
    };
    let step = unix / 30;
    (step.saturating_sub(1)..=step + 1).any(|c| code_at(&secret, c) == code)
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn new_secret() -> String {
    let mut bytes = [0u8; 20];
    getrandom::fill(&mut bytes).expect("os rng unavailable");
    base32_encode(&bytes)
}

pub fn otpauth_uri(issuer: &str, email: &str, secret: &str) -> String {
    let enc = |s: &str| {
        s.bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() {
                    (b as char).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect::<String>()
    };
    format!(
        "otpauth://totp/{}:{}?secret={secret}&issuer={}&algorithm=SHA1&digits=6&period=30",
        enc(issuer),
        enc(email),
        enc(issuer)
    )
}

/// QR code SVG (aucune donnée HTML dedans : uniquement des chemins).
pub fn qr_svg(data: &str) -> String {
    qrcode::QrCode::new(data.as_bytes())
        .map(|c| {
            c.render::<qrcode::render::svg::Color>()
                .min_dimensions(200, 200)
                .dark_color(qrcode::render::svg::Color("#000000"))
                .light_color(qrcode::render::svg::Color("#ffffff"))
                .quiet_zone(true)
                .build()
        })
        .unwrap_or_default()
}

/// Secret stocké chiffré, comme les secrets des canaux.
pub async fn stored_secret(pool: &MySqlPool, user_id: u64) -> ApiResult<Option<String>> {
    let blob: Option<String> = sqlx::query_scalar("SELECT totp_secret FROM users WHERE id = ?")
        .bind(user_id)
        .fetch_one(pool)
        .await?;
    Ok(blob.and_then(|b| crypto::decrypt(&b)))
}

/// Démarre l'enrôlement : nouveau secret en attente (2FA pas encore active).
pub async fn begin_enroll(pool: &MySqlPool, user_id: u64) -> ApiResult<String> {
    let secret = new_secret();
    sqlx::query("UPDATE users SET totp_secret = ?, totp_enabled = FALSE WHERE id = ?")
        .bind(crypto::encrypt(&secret))
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(secret)
}

pub async fn confirm_enroll(pool: &MySqlPool, user_id: u64, code: &str) -> ApiResult<()> {
    let secret = stored_secret(pool, user_id)
        .await?
        .ok_or_else(|| ApiError::BadRequest("start the setup first".into()))?;
    if !verify_code(&secret, code, now()) {
        return Err(ApiError::BadRequest("invalid code".into()));
    }
    sqlx::query("UPDATE users SET totp_enabled = TRUE WHERE id = ?")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn disable(pool: &MySqlPool, user_id: u64, code: Option<&str>) -> ApiResult<()> {
    if let Some(code) = code {
        let secret = stored_secret(pool, user_id).await?.unwrap_or_default();
        if !verify_code(&secret, code, now()) {
            return Err(ApiError::BadRequest("invalid code".into()));
        }
    }
    sqlx::query("UPDATE users SET totp_secret = NULL, totp_enabled = FALSE WHERE id = ?")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn create_challenge(pool: &MySqlPool, user_id: u64) -> ApiResult<String> {
    let token = random_hex(32);
    sqlx::query("INSERT INTO login_challenges (token_hash, user_id, expires_at) VALUES (?, ?, NOW() + INTERVAL 5 MINUTE)")
        .bind(token_hash(&token))
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(token)
}

/// 5 essais max par challenge, 5 minutes de validité, usage unique.
pub async fn verify_challenge(
    pool: &MySqlPool,
    challenge: &str,
    code: &str,
) -> ApiResult<AuthUser> {
    let hash = token_hash(challenge);
    let row: Option<(u64, u8)> =
        sqlx::query_as("SELECT user_id, attempts FROM login_challenges WHERE token_hash = ? AND expires_at > NOW()")
            .bind(&hash)
            .fetch_optional(pool)
            .await?;
    let Some((user_id, attempts)) = row else {
        return Err(ApiError::BadRequest(
            "the sign-in expired, start again".into(),
        ));
    };
    if attempts >= 5 {
        sqlx::query("DELETE FROM login_challenges WHERE token_hash = ?")
            .bind(&hash)
            .execute(pool)
            .await?;
        return Err(ApiError::TooManyRequests);
    }
    let secret = stored_secret(pool, user_id).await?.unwrap_or_default();
    if !verify_code(&secret, code, now()) {
        sqlx::query("UPDATE login_challenges SET attempts = attempts + 1 WHERE token_hash = ?")
            .bind(&hash)
            .execute(pool)
            .await?;
        return Err(ApiError::BadRequest("invalid code".into()));
    }
    sqlx::query("DELETE FROM login_challenges WHERE token_hash = ?")
        .bind(&hash)
        .execute(pool)
        .await?;
    Ok(
        sqlx::query_as("SELECT id, email, CAST(role AS CHAR) AS role FROM users WHERE id = ?")
            .bind(user_id)
            .fetch_one(pool)
            .await?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6238_vectors() {
        // Secret RFC 6238 SHA1 "12345678901234567890", codes tronqués à 6 chiffres.
        let secret = base32_encode(b"12345678901234567890");
        assert_eq!(secret, "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        assert!(verify_code(&secret, "287082", 59));
        assert!(verify_code(&secret, "081804", 1111111109));
        assert!(verify_code(&secret, "005924", 1234567890));
        assert!(!verify_code(&secret, "000000", 59));
        assert_eq!(base32_decode(&secret).unwrap(), b"12345678901234567890");
    }
}
