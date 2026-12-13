//! HTTP endpoints and signing controls for the loopback OIDC issuer.

use std::{collections::HashMap, error::Error, io};

use openidconnect::{
    AccessToken, JsonWebKeyId, PrivateSigningKey,
    core::{CoreEdDsaPrivateSigningKey, CoreIdToken, CoreIdTokenClaims, CoreJwsSigningAlgorithm},
};
use rcgen::{KeyPair, PKCS_ED25519};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};

use super::{CLIENT_ID, CLIENT_SECRET};

pub(super) struct Issuer {
    signing_key: CoreEdDsaPrivateSigningKey,
    client_secret: String,
    pending_token: Option<(String, Value)>,
    token_requests: usize,
}

impl Issuer {
    pub(super) fn new() -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            signing_key: signing_key("initial")?,
            client_secret: CLIENT_SECRET.to_owned(),
            pending_token: None,
            token_requests: 0,
        })
    }

    pub(super) fn rotate_signing_key(&mut self) -> Result<(), Box<dyn Error>> {
        self.signing_key = signing_key("rotated")?;
        Ok(())
    }

    pub(super) fn rotate_client_secret(&mut self, replacement: &str) {
        self.client_secret = replacement.to_owned();
    }

    pub(super) fn stage_token(
        &mut self,
        code: &str,
        issuer: &str,
        audience: &str,
        nonce: &str,
    ) -> Result<(), Box<dyn Error>> {
        assert!(
            self.pending_token.is_none(),
            "previous code must be exchanged"
        );
        let claims: CoreIdTokenClaims = serde_json::from_value(json!({
            "iss": issuer, "aud": [audience], "sub": "operator-1", "nonce": nonce,
            "exp": 4_102_444_800_i64, "iat": 1,
        }))?;
        let access = AccessToken::new("loopback-issuer-access-token".to_owned());
        let token = CoreIdToken::new(
            claims,
            &self.signing_key,
            CoreJwsSigningAlgorithm::EdDsa,
            Some(&access),
            None,
        )?;
        self.pending_token = Some((
            code.to_owned(),
            json!({
                "access_token": access.secret(),
                "token_type": "Bearer",
                "id_token": token.to_string(),
            }),
        ));
        Ok(())
    }

    pub(super) fn has_pending_token(&self) -> bool {
        self.pending_token.is_some()
    }

    pub(super) fn token_requests(&self) -> usize {
        self.token_requests
    }

    pub(super) fn respond(
        &mut self,
        issuer: &str,
        request: &Request,
    ) -> (&'static str, &'static str, String) {
        let body = match request.route.as_str() {
            "GET /.well-known/openid-configuration" => json!({
                "issuer": issuer,
                "authorization_endpoint": format!("{issuer}/authorize"),
                "token_endpoint": format!("{issuer}/token"),
                "jwks_uri": format!("{issuer}/keys"),
                "response_types_supported": ["code"],
                "subject_types_supported": ["public"],
                "id_token_signing_alg_values_supported": ["EdDSA"],
                "token_endpoint_auth_methods_supported": ["client_secret_post"],
            }),
            "GET /keys" => json!({"keys": [self.signing_key.as_verification_key()]}),
            "POST /token" => {
                self.token_requests += 1;
                let form: HashMap<_, _> = url::form_urlencoded::parse(&request.body).collect();
                let field = |name| form.get(name).map(AsRef::as_ref);
                if field("client_id") == Some(CLIENT_ID)
                    && field("client_secret") == Some(self.client_secret.as_str())
                    && self
                        .pending_token
                        .as_ref()
                        .is_some_and(|(code, _)| field("code") == Some(code.as_str()))
                {
                    self.pending_token
                        .take()
                        .expect("registered callback code")
                        .1
                } else {
                    return (
                        "400 Bad Request",
                        "",
                        json!({"error": "invalid_grant"}).to_string(),
                    );
                }
            }
            "GET /redirect" => {
                return (
                    "302 Found",
                    "Location: https://127.0.0.1:1/forbidden\r\n",
                    String::new(),
                );
            }
            _ => return ("404 Not Found", "", String::new()),
        };
        ("200 OK", "", body.to_string())
    }
}

fn signing_key(kid: &str) -> Result<CoreEdDsaPrivateSigningKey, Box<dyn Error>> {
    let pem = KeyPair::generate_for(&PKCS_ED25519)?.serialize_pem();
    Ok(CoreEdDsaPrivateSigningKey::from_ed25519_pem(
        &pem,
        Some(JsonWebKeyId::new(kid.to_owned())),
    )?)
}

pub(super) struct Request {
    route: String,
    body: Vec<u8>,
}

pub(super) async fn read_request(
    stream: &mut (impl AsyncRead + Unpin),
) -> io::Result<Option<Request>> {
    const LIMIT: usize = 8_192;
    let mut stream = BufReader::new(stream.take(LIMIT as u64));
    let mut line = String::new();
    if stream.read_line(&mut line).await? == 0 {
        return Ok(None);
    }
    let route = line
        .split_ascii_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ");
    let mut length = 0;
    loop {
        line.clear();
        if stream.read_line(&mut line).await? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|length| *length <= LIMIT)
                .ok_or(io::ErrorKind::InvalidData)?;
        }
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await?;
    Ok(Some(Request { route, body }))
}
