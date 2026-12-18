//! Settings cards own only display state. Browser, network and vault work
//! run off the UI thread, independently of Oryva library synchronization.
use crate::{Auth, MainWindow, Settings, SettingsPage};
use oryva_platform::provider_auth::{Attempt, Error, Provider, Registration};
use slint::ComponentHandle;
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

fn selected(ui: &MainWindow) -> Option<Provider> {
    match ui.global::<Settings>().get_page() {
        SettingsPage::Youtube => Some(Provider::Youtube),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Restore,
    SignIn,
    Disconnect,
}

#[derive(Default)]
struct Card {
    pending: Option<(Action, Arc<Attempt>)>,
    name: Option<String>,
    checked: Option<Instant>,
    error: Option<Error>,
    // On verification failure, offer local sign-out even without a network.
    saved: bool,
    retry_restore: bool,
}

impl Card {
    fn action(&self) -> Action {
        if self.name.is_some() {
            Action::Disconnect
        } else if self.retry_restore {
            Action::Restore
        } else {
            Action::SignIn
        }
    }

    fn cancel(&mut self) {
        if let Some((Action::SignIn, job)) = &self.pending {
            if job.cancel() {
                self.pending = None;
            }
        }
    }

    fn finish(&mut self, job: &Arc<Attempt>, result: Result<Option<String>, Error>) {
        let Some((action, current)) = &self.pending else {
            return;
        };
        if !Arc::ptr_eq(current, job) {
            return;
        }
        match result {
            Ok(name) => {
                self.saved = name.is_some();
                self.retry_restore = false;
                self.name = name;
                self.checked = Some(Instant::now());
                self.error = None;
            }
            Err(Error::Cancelled) => {}
            Err(error) => {
                if *action == Action::Restore {
                    self.name = None;
                    self.saved = true;
                    self.retry_restore = error != Error::Expired;
                }
                self.error = Some(error);
            }
        }
        self.pending = None;
    }
}

impl Drop for Card {
    fn drop(&mut self) {
        if let Some((_, job)) = &self.pending {
            job.cancel();
        }
    }
}

#[derive(Default)]
struct Accounts {
    retry_session: Option<String>,
    owner: Option<String>,
    cards: HashMap<Provider, Card>,
}

#[derive(Clone, Default)]
pub(super) struct Controller(Rc<RefCell<Accounts>>);

impl Controller {
    pub fn youtube_connected(&self, owner: Option<&str>) -> bool {
        let accounts = self.0.borrow();
        owner.is_some()
            && accounts.owner.as_deref() == owner
            && accounts
                .cards
                .get(&Provider::Youtube)
                .is_some_and(|c| c.name.is_some())
    }

    pub fn set_owner(&self, ui: &MainWindow, owner: Option<&str>) {
        if self.0.borrow().owner.as_deref() != owner {
            *self.0.borrow_mut() = Accounts {
                owner: owner.map(str::to_owned),
                ..Default::default()
            };
            ui.global::<Settings>().set_youtube_notice(false);
            ui.global::<Settings>().set_youtube_declined(false);
            if owner.is_some() {
                self.start(ui, Provider::Youtube, Action::Restore, String::new());
            }
            self.refresh(ui);
        }
    }

    pub fn cancel_sign_ins(&self, ui: &MainWindow) {
        self.0.borrow_mut().retry_session = None;
        ui.global::<Settings>().set_youtube_notice(false);
        for card in self.0.borrow_mut().cards.values_mut() {
            card.cancel();
        }
        self.publish(ui);
    }

    pub fn install(&self, ui: &MainWindow) {
        let settings = ui.global::<Settings>();
        settings.on_youtube_prompt({
            let weak = ui.as_weak();
            let this = self.clone();
            move || {
                let Some(ui) = weak.upgrade() else { return };
                let session = ui.global::<crate::App>().get_youtube_retry_session();
                if session.is_empty() || ui.global::<Auth>().get_locked() {
                    return;
                }
                let mut accounts = this.0.borrow_mut();
                if accounts.owner.is_none()
                    || accounts
                        .cards
                        .get(&Provider::Youtube)
                        .is_some_and(|c| c.name.is_some() || c.pending.is_some())
                {
                    return;
                }
                accounts.retry_session = Some(session.to_string());
                drop(accounts);
                ui.global::<Settings>().set_youtube_notice(true);
                if Attempt::youtube_device_configured() {
                    this.start(&ui, Provider::Youtube, Action::SignIn, String::new());
                } else {
                    this.publish(&ui);
                }
            }
        });
        settings.on_youtube_notice_action({
            let weak = ui.as_weak();
            let this = self.clone();
            move |dismiss| {
                let Some(ui) = weak.upgrade() else { return };
                if dismiss {
                    let mut accounts = this.0.borrow_mut();
                    let retry = accounts.retry_session.take();
                    if let Some(card) = accounts.cards.get_mut(&Provider::Youtube) {
                        card.cancel();
                    }
                    drop(accounts);
                    ui.global::<Settings>().set_youtube_notice(false);
                    if retry.is_some() {
                        ui.global::<Settings>().set_youtube_declined(true);
                    }
                    this.publish(&ui);
                    resume_blocked(&ui, retry);
                } else if !ui.global::<Auth>().get_locked() {
                    this.start(&ui, Provider::Youtube, Action::SignIn, String::new());
                }
            }
        });
        settings.on_open_provider_setup({
            let weak = ui.as_weak();
            move || {
                let Some(ui) = weak.upgrade() else { return };
                let settings = ui.global::<Settings>();
                let url = match selected(&ui) {
                    _ if settings.get_youtube_notice()
                        && !settings.get_activation_code().is_empty() =>
                    {
                        format!(
                            "https://www.google.com/device?user_code={}",
                            settings.get_activation_code()
                        )
                    }
                    Some(Provider::Youtube) => {
                        "https://console.cloud.google.com/auth/clients".into()
                    }
                    Some(Provider::Yandex) => "https://oauth.yandex.ru/".into(),
                    _ => return,
                };
                let weak = ui.as_weak();
                let page = selected(&ui);
                let _ = slint::spawn_local(async move {
                    if blocking::unblock(move || webbrowser::open(&url).is_err()).await {
                        if let Some(ui) = weak.upgrade().filter(|ui| selected(ui) == page) {
                            ui.global::<Settings>()
                                .set_oauth_message(error_text(Error::Browser).into());
                        }
                    }
                });
            }
        });
        settings.on_refresh_provider({
            let weak = ui.as_weak();
            let this = self.clone();
            move || {
                if let Some(ui) = weak.upgrade() {
                    this.refresh(&ui);
                }
            }
        });
        settings.on_provider_action({
            let weak = ui.as_weak();
            let this = self.clone();
            move |client_id, forget| {
                let Some(ui) = weak.upgrade() else { return };
                let Some(provider) = selected(&ui) else {
                    return;
                };
                let mut accounts = this.0.borrow_mut();
                let Some(card) = accounts.cards.get_mut(&provider) else {
                    return;
                };
                let action = if forget && card.saved {
                    Action::Disconnect
                } else {
                    card.action()
                };
                if card.pending.is_some() {
                    card.cancel();
                    drop(accounts);
                    this.publish(&ui);
                } else if !ui.global::<Auth>().get_busy() && !ui.global::<Auth>().get_locked() {
                    drop(accounts);
                    this.start(&ui, provider, action, client_id.to_string());
                }
            }
        });
    }

    fn refresh(&self, ui: &MainWindow) {
        if let Some(provider) = selected(ui) {
            let accounts = self.0.borrow();
            let stale = accounts.cards.get(&provider).is_none_or(|card| {
                card.pending.is_none()
                    && card.error.is_none()
                    && card
                        .checked
                        .is_some_and(|at| at.elapsed() > Duration::from_secs(300))
            });
            if accounts.owner.is_some() && stale {
                drop(accounts);
                self.start(ui, provider, Action::Restore, String::new());
                return;
            }
        }
        self.publish(ui);
    }

    fn start(&self, ui: &MainWindow, provider: Provider, action: Action, id: String) {
        let mut accounts = self.0.borrow_mut();
        let Some(owner) = &accounts.owner else { return };
        let job = Arc::new(Attempt::new(provider, owner));
        let card = accounts.cards.entry(provider).or_default();
        if card.pending.is_some() {
            return;
        }
        card.pending = Some((action, job.clone()));
        drop(accounts);
        if provider == Provider::Youtube
            && action == Action::SignIn
            && Attempt::youtube_device_configured()
        {
            ui.global::<Settings>().set_youtube_notice(true);
        }
        self.publish(ui);
        let weak = ui.as_weak();
        let this = self.clone();
        let _ = slint::spawn_local(async move {
            let worker = job.clone();
            let notify = weak.clone();
            let result = blocking::unblock(move || match action {
                Action::Restore => worker.restore(),
                Action::Disconnect => worker.disconnect().map(|()| None),
                Action::SignIn
                    if provider == Provider::Youtube && Attempt::youtube_device_configured() =>
                {
                    worker
                        .sign_in_device(|| {
                            let _ = notify.upgrade_in_event_loop(|ui| {
                                ui.global::<Settings>().invoke_refresh_provider()
                            });
                        })
                        .map(Some)
                }
                Action::SignIn => {
                    let registration = registration(provider, &id)?;
                    worker
                        .sign_in(registration, |url| webbrowser::open(url).is_ok())
                        .map(Some)
                }
            })
            .await;
            let mut accounts = this.0.borrow_mut();
            let mut retry = None;
            if let Some(card) = accounts.cards.get_mut(&provider) {
                if !card
                    .pending
                    .as_ref()
                    .is_some_and(|(_, active)| Arc::ptr_eq(active, &job))
                {
                    return;
                }
                let resume =
                    provider == Provider::Youtube && action == Action::SignIn && result.is_ok();
                card.finish(&job, result);
                if resume {
                    retry = accounts.retry_session.take();
                }
            }
            drop(accounts);
            if let Some(ui) = weak.upgrade() {
                if provider == Provider::Youtube
                    && action == Action::SignIn
                    && this
                        .0
                        .borrow()
                        .cards
                        .get(&provider)
                        .is_some_and(|c| c.name.is_some())
                {
                    ui.global::<Settings>().set_youtube_notice(false);
                }
                if selected(&ui) == Some(provider) || provider == Provider::Youtube {
                    this.publish(&ui);
                }
                resume_blocked(&ui, retry);
            }
        });
    }

    fn publish(&self, ui: &MainWindow) {
        let settings = ui.global::<Settings>();
        let accounts = self.0.borrow();
        let provider = selected(ui);
        let card = provider.and_then(|p| accounts.cards.get(&p));
        let (message, button) = match card {
            None => ("Sign in to Oryva first.", ""),
            Some(card) => match &card.pending {
                Some((Action::SignIn, _)) => ("Finish signing in through your browser.", "Cancel"),
                Some(_) => ("Loading", ""),
                None => {
                    let message = card.error.map(error_text).unwrap_or_else(|| {
                        if card.name.is_some() {
                            "Connected"
                        } else {
                            "Not connected"
                        }
                    });
                    let button = match card.action() {
                        Action::Restore => "Retry",
                        Action::Disconnect => "Sign out",
                        Action::SignIn => "Sign in",
                    };
                    (message, button)
                }
            },
        };
        settings.set_provider_name(
            card.and_then(|c| c.name.as_deref())
                .unwrap_or_default()
                .into(),
        );
        settings.set_oauth_message(message.into());
        let youtube = accounts.cards.get(&Provider::Youtube);
        settings.set_youtube_busy(youtube.is_some_and(|c| c.pending.is_some()));
        settings.set_youtube_oauth_connected(youtube.is_some_and(|c| c.name.is_some()));
        settings.set_youtube_error(
            youtube
                .and_then(|c| c.error)
                .map(error_text)
                .unwrap_or_default()
                .into(),
        );
        settings.set_activation_code(
            youtube
                .and_then(|c| c.pending.as_ref())
                .and_then(|(_, job)| job.activation_code())
                .unwrap_or_default()
                .into(),
        );
        settings.set_provider_button(button.into());
        settings.set_provider_can_forget(
            card.is_some_and(|c| c.saved && c.name.is_none() && c.pending.is_none()),
        );
        settings.set_provider_setup(
            button == "Sign in"
                && match provider {
                    Some(Provider::Youtube) => {
                        !Attempt::youtube_device_configured() && youtube_client_path().is_none()
                    }
                    Some(Provider::Yandex) => std::env::var_os("ORYVA_YANDEX_CLIENT_ID").is_none(),
                    _ => false,
                },
        );
    }
}

fn resume_blocked(ui: &MainWindow, retry: Option<String>) {
    let app = ui.global::<crate::App>();
    if retry.is_some_and(|session| {
        !session.is_empty() && session == app.get_youtube_retry_session().as_str()
    }) {
        app.invoke_play_pause();
    }
}

fn youtube_client_path() -> Option<std::path::PathBuf> {
    std::env::var_os("ORYVA_YOUTUBE_CLIENT_JSON")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            let home = std::env::var_os(if cfg!(windows) { "LOCALAPPDATA" } else { "HOME" })?;
            let path = std::path::PathBuf::from(home).join(".oryva-native/youtube-client.json");
            path.is_file().then_some(path)
        })
}

fn registration(provider: Provider, id: &str) -> Result<Registration, Error> {
    match provider {
        Provider::Spotify => Ok(Registration::spotify()),
        Provider::Yandex => Registration::yandex(
            &std::env::var("ORYVA_YANDEX_CLIENT_ID").unwrap_or_else(|_| id.to_owned()),
        ),
        Provider::Youtube => {
            let path = youtube_client_path()
                .or_else(|| {
                    rfd::FileDialog::new()
                        .add_filter("Google OAuth Desktop", &["json"])
                        .pick_file()
                })
                .ok_or(Error::Cancelled)?;
            Registration::youtube(&path)
        }
    }
}

fn error_text(error: Error) -> &'static str {
    match error {
        Error::Browser => "Could not open the browser.",
        Error::Port => "The sign-in port is busy.",
        Error::Timeout | Error::Expired => "Session expired. Sign in again.",
        Error::Configuration => "Check the OAuth client settings.",
        Error::Network => "Unable to reach the server. Please check your connection.",
        Error::Vault => "Check your system keyring.",
        Error::Forbidden => "Access denied. Check app permissions.",
        Error::YoutubePermission => "Sign in again and allow access to YouTube.",
        Error::Cancelled | Error::Failed => "Couldn’t complete this step. Try again.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_and_previous_owner_results_do_not_replace_the_active_card() {
        let previous = Arc::new(Attempt::new(Provider::Youtube, "liner:first"));
        let active = Arc::new(Attempt::new(Provider::Youtube, "liner:second"));
        let mut card = Card::default();
        card.pending = Some((Action::SignIn, active.clone()));
        card.finish(&previous, Ok(Some("Previous user".into())));
        assert!(card.name.is_none() && card.pending.is_some());
        card.cancel();
        card.finish(&active, Ok(Some("Cancelled user".into())));
        assert!(card.name.is_none() && card.pending.is_none());
    }

    #[test]
    fn transient_verification_failure_allows_retry_and_local_sign_out() {
        let check = Arc::new(Attempt::new(Provider::Spotify, "liner:fixture"));
        let mut card = Card::default();
        card.pending = Some((Action::Restore, check.clone()));
        card.finish(&check, Err(Error::Network));
        assert!(card.saved && card.action() == Action::Restore);
        let retry = Arc::new(Attempt::new(Provider::Spotify, "liner:fixture"));
        card.pending = Some((Action::Restore, retry.clone()));
        card.finish(&retry, Err(Error::Expired));
        assert!(card.saved && card.action() == Action::SignIn);
    }
}
