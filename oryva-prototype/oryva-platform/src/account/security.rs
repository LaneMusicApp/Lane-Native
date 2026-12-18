//! Authenticated Hyprr operations. All requests run on the account worker.
use super::*;

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Capabilities {
    pub sessions: bool,
    pub email_change: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub current: bool,
    pub platform: Option<String>,
    pub client_version: Option<String>,
    pub issued_at: Option<String>,
    pub last_seen_at: Option<String>,
    pub online: bool,
}

#[derive(Deserialize)]
pub struct Challenges {
    pub current: EmailReceipt,
    pub next: EmailReceipt,
}

impl AccountClient {
    fn security<T: DeserializeOwned>(
        &mut self,
        method: Method,
        path: &[&str],
        body: Option<Value>,
        expected: u16,
    ) -> Result<T, Error> {
        if !matches!(
            self.session.as_ref().map(|s| s.backend),
            Some(Backend::Hyprr)
        ) {
            return Err(Error::Expired);
        }
        let url = self.api_url(path)?;
        self.request_status(method, url, body, Some(expected))
    }

    pub fn security_capabilities(&mut self) -> Result<Capabilities, Error> {
        match self.security(
            Method::GET,
            &["v1", "me", "security-capabilities"],
            None,
            200,
        ) {
            Err(Error::Http { status: 404, .. }) => Ok(Capabilities::default()),
            other => other,
        }
    }

    pub fn sessions(&mut self) -> Result<Vec<Device>, Error> {
        #[derive(Deserialize)]
        struct List {
            sessions: Vec<Device>,
        }
        let List { sessions } = self.security(Method::GET, &["v1", "me", "sessions"], None, 200)?;
        let mut ids = std::collections::HashSet::new();
        if sessions.iter().filter(|s| s.current).count() != 1
            || sessions
                .iter()
                .any(|s| s.id.is_empty() || !ids.insert(&s.id))
        {
            return Err(Error::InvalidResponse);
        }
        Ok(sessions)
    }

    pub fn revoke_session(&mut self, device: &Device) -> Result<(), Error> {
        if device.current
            || device.id.is_empty()
            || !device
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(Error::InvalidResponse);
        }
        self.security(
            Method::DELETE,
            &["v1", "me", "sessions", &device.id],
            None,
            204,
        )
    }

    pub fn revoke_others(&mut self) -> Result<u64, Error> {
        #[derive(Deserialize)]
        struct ResultCount {
            revoked: u64,
        }
        let result: ResultCount = self.security(
            Method::POST,
            &["v1", "me", "sessions", "revoke-others"],
            None,
            200,
        )?;
        Ok(result.revoked)
    }

    pub fn email_change_codes(&mut self, email: &str) -> Result<Challenges, Error> {
        let pair: Challenges = self.security(
            Method::POST,
            &["v1", "me", "email-change", "code"],
            Some(json!({"newEmail":email})),
            202,
        )?;
        Ok(Challenges {
            current: pair.current.validate()?,
            next: pair.next.validate()?,
        })
    }

    pub fn change_email(
        &mut self,
        email: &str,
        pair: Challenges,
        current: &str,
        next: &str,
    ) -> Result<(), Error> {
        self.security(
            Method::PATCH,
            &["v1", "me", "email"],
            Some(json!({
                "newEmail":email,
                "current":{"challenge":pair.current.challenge,"code":current},
                "next":{"challenge":pair.next.challenge,"code":next}
            })),
            204,
        )
    }
}
