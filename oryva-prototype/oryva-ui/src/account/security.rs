use super::*;
use oryva_platform::account::security::{Capabilities, Challenges, Device};

pub(crate) enum Action {
    List,
    Revoke(String),
    RevokeOthers,
    Send(String),
    Confirm(Zeroizing<String>, Zeroizing<String>),
}

pub(super) enum Update {
    Flags(Capabilities),
    Devices(Vec<Device>),
    Codes(String, u32),
    Changed(String),
    Failed(Error, bool),
}

#[derive(Default)]
pub(super) struct Worker {
    flags: Capabilities,
    pending: Option<(String, Challenges)>,
}

impl Worker {
    pub(super) fn refresh(&mut self, client: &mut AccountClient) -> Capabilities {
        self.flags = client.security_capabilities().unwrap_or_default();
        if !self.flags.email_change {
            self.pending = None;
        }
        self.flags
    }

    pub(super) fn execute(
        &mut self,
        client: &mut AccountClient,
        action: Action,
    ) -> Result<Update, Error> {
        match action {
            Action::List if self.flags.sessions => {}
            Action::Revoke(id) if self.flags.sessions => {
                let device = client
                    .sessions()?
                    .into_iter()
                    .find(|d| d.id == id)
                    .ok_or(Error::InvalidResponse)?;
                client.revoke_session(&device)?;
            }
            Action::RevokeOthers if self.flags.sessions => {
                client.revoke_others()?;
            }
            Action::Send(email) if self.flags.email_change => {
                self.pending = None;
                let pair = client.email_change_codes(&email)?;
                let wait = pair.current.retry_after.max(pair.next.retry_after);
                self.pending = Some((email.clone(), pair));
                return Ok(Update::Codes(email, wait));
            }
            Action::Confirm(current, next) if self.flags.email_change => {
                // Either code may have been consumed even if the pair was rejected.
                let (email, pair) = self.pending.take().ok_or(Error::InvalidResponse)?;
                client.change_email(&email, pair, &current, &next)?;
                return Ok(Update::Changed(email));
            }
            _ => return Err(Error::InvalidResponse),
        }
        client.sessions().map(Update::Devices)
    }
}

fn dispatch(ui: &MainWindow, tx: &Sender<Command>, action: Action) {
    let auth = ui.global::<Auth>();
    let owner = ui.global::<App>().get_account_profile().owner.to_string();
    if auth.get_busy() || auth.get_locked() || !owner.starts_with("hyprr:") {
        return;
    }
    match &action {
        Action::Send(email) => {
            if !auth.get_email_change() || auth.invoke_remaining(auth.get_email_deadline()) > 0 {
                return;
            }
            if signup::validate_email(email).is_err()
                || email.len() > 254
                || email == auth.get_email().as_str()
            {
                auth.set_message("Enter a valid email address.".into());
                return;
            }
            auth.set_pending_email("".into());
        }
        Action::Confirm(a, b) => {
            if !auth.get_email_change() || auth.get_pending_email().is_empty() {
                return;
            }
            if [a, b]
                .iter()
                .any(|c| c.len() != 6 || !c.bytes().all(|n| n.is_ascii_digit()))
            {
                auth.set_message("Six-digit code".into());
                return;
            }
        }
        _ if !auth.get_sessions_enabled() => return,
        Action::List => auth.set_devices(ModelRc::default()),
        _ => {}
    }
    begin(&auth, tx, Command::Security(owner, action), "");
}

pub(super) fn install(ui: &MainWindow, tx: Sender<Command>) {
    let auth = ui.global::<Auth>();
    let weak = ui.as_weak();
    let sessions = tx.clone();
    auth.on_manage_sessions(move |id, all| {
        if let Some(ui) = weak.upgrade() {
            let action = if all {
                Action::RevokeOthers
            } else if id.is_empty() {
                Action::List
            } else {
                Action::Revoke(id.to_string())
            };
            dispatch(&ui, &sessions, action);
        }
    });
    let weak = ui.as_weak();
    auth.on_change_email(move |address, current, next| {
        if let Some(ui) = weak.upgrade() {
            let action = if ui.global::<Auth>().get_pending_email().is_empty() {
                Action::Send(address.trim().to_lowercase())
            } else {
                Action::Confirm(
                    Zeroizing::new(current.to_string()),
                    Zeroizing::new(next.to_string()),
                )
            };
            dispatch(&ui, &tx, action);
        }
    });
}

pub(super) fn clear(auth: &Auth) {
    auth.set_sessions_enabled(false);
    auth.set_email_change(false);
    auth.set_devices(ModelRc::default());
    auth.set_pending_email("".into());
    auth.set_email_deadline(0);
}

pub(super) fn apply(ui: &MainWindow, owner: &str, update: Update) {
    let auth = ui.global::<Auth>();
    if auth.get_locked() || ui.global::<App>().get_account_profile().owner != owner {
        return;
    }
    if let Update::Flags(flags) = update {
        auth.set_sessions_enabled(flags.sessions);
        auth.set_email_change(flags.email_change && !auth.get_email().is_empty());
        if !flags.sessions {
            auth.set_devices(ModelRc::default());
        }
        if !auth.get_email_change() {
            auth.set_pending_email("".into());
        }
        return;
    }
    auth.set_busy(matches!(update, Update::Changed(_)));
    auth.set_message("".into());
    match update {
        Update::Devices(rows) => auth.set_devices(model(
            rows.into_iter()
                .map(|d| crate::SessionRow {
                    id: d.id.into(),
                    current: d.current,
                    online: d.online,
                    name: format!(
                        "{} {}",
                        d.platform.unwrap_or_default(),
                        d.client_version.unwrap_or_default()
                    )
                    .trim()
                    .into(),
                    activity: d.last_seen_at.or(d.issued_at).unwrap_or_default().into(),
                })
                .collect(),
        )),
        Update::Codes(email, wait) => {
            auth.set_pending_email(email.into());
            auth.set_email_deadline(signup::now_seconds().wrapping_add(wait as i32));
        }
        Update::Changed(email) => {
            auth.set_email(email.into());
            auth.set_pending_email("".into());
            auth.set_email_deadline(0);
            auth.set_password_challenge("".into());
            auth.set_password_deadline(0);
            auth.set_devices(ModelRc::default());
            ui.global::<crate::Settings>()
                .set_account_dialog(crate::AccountDialog::Closed);
        }
        Update::Failed(e, email_action) => {
            if email_action {
                auth.set_pending_email("".into());
                if let Error::Http {
                    retry_after: Some(delay),
                    ..
                } = &e
                {
                    let wait = auth
                        .invoke_remaining(auth.get_email_deadline())
                        .max(delay.as_secs() as i32);
                    auth.set_email_deadline(signup::now_seconds().wrapping_add(wait));
                }
            }
            auth.set_message(signup::auth_message(&e).into());
        }
        Update::Flags(_) => unreachable!(),
    }
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;
    use oryva_platform::account::ErrorCode;
    use slint::platform::{
        Platform, PlatformError, WindowAdapter, software_renderer::MinimalSoftwareWindow,
    };

    struct Headless;
    impl Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(MinimalSoftwareWindow::new(Default::default()))
        }
    }

    #[test]
    fn security_forms_gate_independently_and_reject_stale_or_invalid_pairs() {
        slint::platform::set_platform(Box::new(Headless)).unwrap();
        let ui = MainWindow::new().unwrap();
        let auth = ui.global::<Auth>();
        let owner = "hyprr:fixture";
        ui.global::<App>().set_account_profile(crate::ProfileCard {
            owner: owner.into(),
            ..Default::default()
        });
        auth.set_locked(false);
        auth.set_email("old@example.invalid".into());
        let (tx, rx) = mpsc::channel();
        signup::install(&ui, tx.clone());
        install(&ui, tx);
        let request =
            || auth.invoke_change_email("New@example.invalid".into(), "".into(), "".into());
        let list = || auth.invoke_manage_sessions("".into(), false);
        request();
        list();
        assert!(rx.try_recv().is_err());
        apply(
            &ui,
            owner,
            Update::Flags(Capabilities {
                sessions: true,
                email_change: false,
            }),
        );
        request();
        list();
        assert!(matches!(
            rx.try_recv(),
            Ok(Command::Security(_, Action::List))
        ));
        let other = serde_json::from_value(serde_json::json!({
            "id":"other","current":false,"online":true,"platform":"Android"
        }))
        .unwrap();
        apply(&ui, "hyprr:other", Update::Devices(vec![other]));
        assert_eq!(auth.get_devices().row_count(), 0);
        apply(&ui, owner, Update::Devices(vec![]));
        auth.invoke_manage_sessions("other".into(), false);
        assert!(
            matches!(rx.try_recv(), Ok(Command::Security(_, Action::Revoke(id))) if id == "other")
        );
        apply(&ui, owner, Update::Failed(Error::Timeout, false));
        assert!(!auth.get_busy() && !auth.get_locked());
        auth.invoke_manage_sessions("".into(), true);
        assert!(matches!(
            rx.try_recv(),
            Ok(Command::Security(_, Action::RevokeOthers))
        ));
        apply(&ui, owner, Update::Devices(vec![]));
        apply(
            &ui,
            owner,
            Update::Flags(Capabilities {
                sessions: false,
                email_change: true,
            }),
        );
        list();
        request();
        assert!(
            matches!(rx.try_recv(), Ok(Command::Security(_, Action::Send(email))) if email == "new@example.invalid")
        );
        apply(&ui, owner, Update::Codes("new@example.invalid".into(), 30));
        auth.invoke_change_email("".into(), "000001".into(), "123".into());
        assert!(rx.try_recv().is_err());
        auth.invoke_change_email("".into(), "000001".into(), "123456".into());
        assert!(matches!(
            rx.try_recv(),
            Ok(Command::Security(_, Action::Confirm(..)))
        ));
        apply(
            &ui,
            owner,
            Update::Failed(
                Error::Http {
                    status: 400,
                    code: Some(ErrorCode::InvalidEmailCode),
                    retry_after: None,
                },
                true,
            ),
        );
        assert!(auth.get_pending_email().is_empty());
        assert!(!auth.get_message().is_empty());
        request();
        assert!(rx.try_recv().is_err());
        apply(
            &ui,
            "hyprr:other",
            Update::Changed("other@example.invalid".into()),
        );
        assert_eq!(auth.get_email(), "old@example.invalid");
        auth.set_email_deadline(0);
        request();
        assert!(matches!(
            rx.try_recv(),
            Ok(Command::Security(_, Action::Send(_)))
        ));
        apply(&ui, owner, Update::Codes("new@example.invalid".into(), 30));
        auth.invoke_change_email("".into(), "000001".into(), "654321".into());
        assert!(matches!(
            rx.try_recv(),
            Ok(Command::Security(_, Action::Confirm(..)))
        ));
        apply(&ui, owner, Update::Changed("new@example.invalid".into()));
        assert_eq!(auth.get_email(), "new@example.invalid");
        clear(&auth);
        assert!(!auth.get_sessions_enabled() && !auth.get_email_change());
    }
}
