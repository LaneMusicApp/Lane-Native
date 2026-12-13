//! Public identity and music come from the share service. Only the account
//! worker may read relationships, and only for the signed-in backend.
use crate::{
    App, Auth, CollectionRow, MainWindow, ProfileCard, State, account, collections, publish_player,
};
use lane_core::account::{Privacy, Profile};
use lane_platform::catalog::{ProfileCustomization, PublicProfile};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{cell::RefCell, rc::Rc, sync::mpsc};

pub struct Loaded {
    profile: PublicProfile,
    can_follow: bool,
}

pub fn follow_id<'a>(viewer: &str, target: &'a str) -> Option<&'a str> {
    let (a, me) = viewer.split_once(':')?;
    let (b, id) = target.split_once(':')?;
    (a == b && !me.is_empty() && !id.is_empty() && me != id).then_some(id)
}

fn check_social(public: &Profile, social: &Profile) -> Result<(), String> {
    if social.id != public.id
        || social.is_public == Some(false)
        || social.privacy.as_ref().and_then(|p| p.is_public) == Some(false)
    {
        return Err("Profile unavailable".into());
    }
    Ok(())
}

pub fn load(state: &State, target: &str) -> mpsc::Receiver<Result<Loaded, String>> {
    let catalog = state.catalog.clone();
    let viewer = state.desktop.account_owner().unwrap_or_default().to_owned();
    let commands = state.account_commands.clone();
    let target = target.to_owned();
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let read = |id: &str| {
            let (send, receive) = mpsc::sync_channel(1);
            commands
                .as_ref()?
                .send(account::Command::ReadProfile(
                    viewer.clone(),
                    id.into(),
                    send,
                ))
                .ok()?;
            receive.recv().ok().flatten()
        };
        let fetch = || {
            let catalog = catalog.ok_or("Profile unavailable")?;
            let own_backend = viewer.split_once(':').map(|(backend, _)| backend);
            // Search rows carry backend:username; older user pins may carry a bare ID.
            let (backend, username, pinned) = if let Some((backend, name)) = target.split_once(':') {
                (backend, name.to_owned(), None)
            } else {
                let pinned = read(&target)
                    .filter(|p| p.id == target)
                    .ok_or("Profile unavailable")?;
                (
                    own_backend.ok_or("Profile unavailable")?,
                    pinned.username.clone(),
                    Some(pinned),
                )
            };
            let mut profile = catalog
                .public_profile(&username, backend, true)?
                .ok_or("Profile unavailable")?;
            let owner = format!("{backend}:{}", profile.social.id);
            let mut enabled = false;
            if own_backend == Some(backend)
                && let Some(mut social) = pinned.or_else(|| read(&profile.social.id))
            {
                check_social(&profile.social, &social)?;
                if social.username.is_empty() {
                    social.username = profile.social.username;
                }
                profile.social = social;
                enabled = follow_id(&viewer, &owner).is_some();
            }
            Ok(Loaded {
                profile,
                can_follow: enabled,
            })
        };
        let _ = tx.send(fetch());
    });
    rx
}

fn count(value: Option<u64>) -> SharedString {
    value.map_or_else(|| "—".into(), |n| n.to_string().into())
}

pub fn stats(card: &mut ProfileCard, profile: &Profile) {
    card.followers = count(profile.followers_count);
    card.following_count = count(profile.following_count);
    card.likes = count(profile.liked_tracks_count);
    card.listened = profile
        .listened_duration_ms
        .filter(|ms| ms.is_finite() && *ms >= 0.0)
        .map_or_else(
            || "—".into(),
            |ms| ((ms / 60_000.0) as u64).to_string().into(),
        );
}

pub fn privacy(app: &App, privacy: &Privacy) {
    if let Some(public) = privacy.is_public {
        let mut card = app.get_account_profile();
        card.can_share = public;
        if !public {
            card.link = "".into();
        }
        app.set_account_profile(card);
    }
}

pub fn music(state: &mut State, card: &mut ProfileCard, music: ProfileCustomization) {
    let Some(catalog) = state.catalog.clone() else {
        return;
    };
    let mut tracks = music.tracks();
    for track in &mut tracks {
        track.cover_url = catalog.profile_media_url(&track.cover_url);
    }
    let indices = state.register_tracks(tracks);
    card.tracks = ModelRc::new(VecModel::from(
        indices
            .into_iter()
            .map(|i| state.track_row(i))
            .collect::<Vec<_>>(),
    ));
    card.artist = music
        .artist
        .filter(|a| !a.id.is_empty())
        .map(|artist| CollectionRow {
            kind: collections::ARTIST,
            id: artist.id.into(),
            title: artist.name.into(),
            cover_slot: state.register_cover(&catalog.profile_media_url(&artist.cover_url)),
            ..Default::default()
        })
        .unwrap_or_default();
    let url = catalog.profile_media_url(music.banner.as_deref().unwrap_or_default());
    card.banner_slot = if url.is_empty() {
        0
    } else {
        state.register_cover(&format!("profile-banner:{url}"))
    };
}

impl Loaded {
    pub fn into_card(self, state: &mut State) -> ProfileCard {
        let p = self.profile;
        let mut card = ProfileCard {
            owner: format!("{}:{}", p.backend, p.social.id).into(),
            display_name: p.display_name.unwrap_or_default().into(),
            username: p.social.username.as_str().into(),
            bio: p.bio.unwrap_or_default().into(),
            avatar_slot: state.register_cover(p.avatar_url.as_deref().unwrap_or_default()),
            following: p.social.is_following.unwrap_or(false),
            can_follow: self.can_follow,
            can_share: true,
            ..Default::default()
        };
        stats(&mut card, &p.social);
        music(state, &mut card, p.customization);
        card
    }
}

fn bio_token(line: &str) -> Option<&str> {
    let token = line.trim().strip_prefix("https://lane-app.site/s/")?;
    (token.len() == 22 && token.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')))
        .then_some(token)
}

fn install_bio(ui: &MainWindow, state: &Rc<RefCell<State>>) {
    let app = ui.global::<App>();
    let weak = ui.as_weak();
    let catalog = state.borrow().catalog.clone();
    let (send, receive) = mpsc::channel();
    app.on_resolve_bio(move |own, owner, bio| {
        let Some(catalog) = catalog.clone() else { return };
        if bio.len() > 2000 || !bio.lines().any(|line| bio_token(line).is_some()) { return; }
        let weak = weak.clone();
        let send = send.clone();
        let owner = owner.to_string();
        let bio = bio.to_string();
        std::thread::spawn(move || {
            let mut profiles = std::collections::HashMap::new();
            for token in bio.lines().filter_map(bio_token).take(12) {
                profiles.entry(token.to_owned()).or_insert_with(|| catalog.shared_profile(token));
            }
            if send.send((own, owner, bio, profiles)).is_ok() {
                let _ = weak.upgrade_in_event_loop(|ui| ui.global::<App>().invoke_bio_ready());
            }
        });
    });
    let state = state.clone();
    let weak = ui.as_weak();
    app.on_bio_ready(move || {
        let Some(ui) = weak.upgrade() else { return };
        let app = ui.global::<App>();
        while let Ok((own, owner, bio, profiles)) = receive.try_recv() {
            let mut card = if own { app.get_account_profile() } else { app.get_public_profile() };
            if card.owner != owner.as_str() || card.bio != bio.as_str() { continue; }
            let lines = bio.lines().map(|line| {
                if let Some(Some(profile)) = bio_token(line).and_then(|id| profiles.get(id)) {
                    return collections::profile_rows(&mut state.borrow_mut(), vec![profile.clone()]).remove(0);
                }
                CollectionRow { title: line.into(), ..Default::default() }
            }).collect::<Vec<_>>();
            card.bio_lines = ModelRc::new(VecModel::from(lines));
            if own { app.set_account_profile(card); } else { app.set_public_profile(card); }
        }
    });
}

pub fn install(ui: &MainWindow, state: &Rc<RefCell<State>>) {
    install_bio(ui, state);
    let app = ui.global::<App>();
    let weak = ui.as_weak();
    let playback = state.clone();
    app.on_play_profile_track(move |own, position| {
        let Some(ui) = weak.upgrade() else { return };
        let app = ui.global::<App>();
        let card = if own {
            app.get_account_profile()
        } else {
            app.get_public_profile()
        };
        let indices: Vec<_> = card.tracks.iter().map(|row| row.index as usize).collect();
        if position as usize >= indices.len() {
            return;
        }
        let mut state = playback.borrow_mut();
        state.play_catalog(
            &indices,
            position as usize,
            &format!("profile:{}", card.owner),
        );
        publish_player(&ui, &mut state);
    });
    let weak = ui.as_weak();
    let state = state.clone();
    app.on_profile_action(move |own, share| {
        let Some(ui) = weak.upgrade() else { return };
        let app = ui.global::<App>();
        let auth = ui.global::<Auth>();
        if auth.get_busy() || auth.get_locked() {
            return;
        }
        let card = if own {
            app.get_account_profile()
        } else {
            app.get_public_profile()
        };
        let state = state.borrow();
        let Some(commands) = &state.account_commands else {
            return;
        };
        if share && card.can_share {
            let title = if card.display_name.is_empty() {
                card.username
            } else {
                card.display_name
            };
            account::begin(
                &auth,
                commands,
                account::Command::ShareProfile(own, card.owner.to_string(), title.to_string()),
                "Creating public link…",
            );
        } else if !share && !own && card.can_follow {
            account::begin(
                &auth,
                commands,
                account::Command::Follow(card.owner.to_string(), !card.following),
                "Saving…",
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_standalone_lane_share_links_are_previewed() {
        let token = "abcdefghijklmnopqrst-_";
        let link = format!("https://lane-app.site/s/{token}");
        assert_eq!(bio_token(&link), Some(token));
        assert_eq!(bio_token(&format!("{link}/extra")), None);
        assert_eq!(bio_token(&link.replace("lane-app.site", "example.invalid")), None);
        assert_eq!(bio_token("https://lane-app.site/s/short"), None);
    }

    #[test]
    fn relationships_are_scoped_to_the_viewers_service() {
        assert_eq!(follow_id("liner:one", "liner:two"), Some("two"));
        for target in ["liner:one", "hyprr:two", "two", "liner:"] {
            assert_eq!(follow_id("liner:one", target), None);
        }
    }

    #[test]
    fn private_or_mismatched_social_response_cannot_publish_public_card() {
        let public = Profile {
            id: "two".into(),
            ..Default::default()
        };
        let mut social = public.clone();
        assert!(check_social(&public, &social).is_ok());
        social.privacy = Some(Privacy {
            is_public: Some(false),
            ..Default::default()
        });
        assert!(check_social(&public, &social).is_err());
        assert!(check_social(&public, &Profile::default()).is_err());
    }
}
