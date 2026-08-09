// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2025 Ryan Cohan

use crate::api::ApiRequest;
use crate::api::models::{Album, Artist, Playlist};
use super::{
    App, ArtistDetailFocus, HomeSectionFocus, PendingPlay, StatusLevel, Tab, View,
};

impl App {
    // ── Tab switching ─────────────────────────────────────────────────────────

    pub fn next_tab(&mut self) {
        self.current_tab = match self.current_tab {
            Tab::Home      => Tab::Favorites,
            Tab::Favorites => Tab::Artists,
            Tab::Artists   => Tab::Albums,
            Tab::Albums    => Tab::Playlists,
            Tab::Playlists => Tab::Search,
            Tab::Search    => Tab::Home,
        };
        self.view_stack.clear();
        if self.current_tab == Tab::Search {
            self.search.active = true;
            self.search.query.clear();
        }
    }

    pub fn prev_tab(&mut self) {
        self.current_tab = match self.current_tab {
            Tab::Home      => Tab::Search,
            Tab::Favorites => Tab::Home,
            Tab::Artists   => Tab::Favorites,
            Tab::Albums    => Tab::Artists,
            Tab::Playlists => Tab::Albums,
            Tab::Search    => Tab::Playlists,
        };
        self.view_stack.clear();
        if self.current_tab == Tab::Search {
            self.search.active = true;
            self.search.query.clear();
        }
    }

    pub fn set_tab(&mut self, tab: Tab) {
        self.current_tab = tab;
        self.view_stack.clear();
        if self.current_tab == Tab::Search {
            self.search.active = true;
            self.search.query.clear();
        }
    }

    // ── View stack ────────────────────────────────────────────────────────────

    pub fn go_back(&mut self) {
        if self.search.active {
            self.search.active = false;
            return;
        }
        self.view_stack.pop();
    }

    // ── Opening views ─────────────────────────────────────────────────────────

    pub fn open_selected_artist(&mut self) {
        let Some(artist) = self.artists.selected_item().cloned() else { return };
        self.open_artist(artist);
    }

    pub fn open_artist(&mut self, artist: Artist) {
        let id = artist.id;
        let picture_id = artist.picture.clone();
        let needs_fetch = self.ensure_artist_detail(artist);
        self.view_stack.push(View::ArtistDetail(id));
        if needs_fetch {
            tracing::debug!("Loading artist detail for artist {}", id);
            let _ = self.api_tx.send(ApiRequest::LoadArtistTopTracks { artist_id: id, next_link: None });
            let _ = self.api_tx.send(ApiRequest::LoadArtistAlbums { artist_id: id, next_link: None });
            let _ = self.api_tx.send(ApiRequest::LoadArtistDetails { artist_id: id });
            let _ = self.api_tx.send(ApiRequest::LoadArtistBio { artist_id: id });
            if let Some(picture_id) = picture_id {
                let _ = self.api_tx.send(ApiRequest::FetchArtistArt { artist_id: id, picture_id });
            }
        }
    }

    pub fn open_album(&mut self, album: Album) {
        let album_id = album.id;
        let needs_fetch = self.ensure_album_detail(album);
        self.view_stack.push(View::AlbumDetail(album_id));
        if needs_fetch {
            let _ = self.api_tx.send(ApiRequest::LoadAlbumDetails { album_id });
        }
    }

    pub fn open_selected_album(&mut self) {
        let album = if let Some(View::ArtistDetail(id)) = self.view_stack.last() {
            self.detail_cache.artists.get(id).and_then(|detail| {
                match detail.focus {
                    ArtistDetailFocus::Albums => detail.albums.selected_item().cloned(),
                    ArtistDetailFocus::EPs => detail.eps.selected_item().cloned(),
                    ArtistDetailFocus::Singles => detail.singles.selected_item().cloned(),
                    _ => None,
                }
            })
        } else {
            None
        };
        if let Some(album) = album {
            self.open_album(album);
        }
    }

    pub fn open_selected_fav_album(&mut self) {
        if let Some(album) = self.fav_albums.selected_item().cloned() {
            self.open_album(album);
        }
    }

    pub fn open_playlist(&mut self, playlist: Playlist) {
        let uuid = playlist.uuid.clone();
        let from_home = self.current_tab == Tab::Home;
        let needs_fetch = if from_home {
            self.reset_playlist_detail(playlist);
            true
        } else {
            self.ensure_playlist_detail(playlist)
        };
        self.view_stack.push(View::PlaylistDetail(uuid.clone()));
        if needs_fetch {
            if from_home {
                let _ = self.api_tx.send(ApiRequest::LoadMixTracks { uuid, offset: 0 });
            } else {
                let _ = self.api_tx.send(ApiRequest::LoadPlaylistDetails { uuid, next_link: None });
            }
        }
    }

    pub fn open_selected_playlist(&mut self) {
        let Some(playlist) = self.playlists.selected_item().cloned() else { return };
        self.open_playlist(playlist);
    }

    pub fn open_selected_home_item(&mut self) {
        use super::HomeSectionFocus;
        match self.home_section_focus {
            HomeSectionFocus::NewReleases => {
                if let Some(playlist) = self.home_new_releases.selected_item().cloned() {
                    self.open_playlist(playlist);
                }
            }
            HomeSectionFocus::DailyMixes => {
                if let Some(playlist) = self.home_daily_mixes.selected_item().cloned() {
                    self.open_playlist(playlist);
                }
            }
            HomeSectionFocus::DiscoveryMixes => {
                if let Some(playlist) = self.home_discovery_mixes.selected_item().cloned() {
                    self.open_playlist(playlist);
                }
            }
        }
    }

    pub fn go_to_artist_from_track(&mut self, track: &crate::api::models::Track) {
        let artist_names: Vec<String> = if !track.artists.is_empty() {
            track.artists.iter().map(|a| a.name.clone()).collect()
        } else if let Some(ref artist) = track.artist {
            vec![artist.name.clone()]
        } else {
            Vec::new()
        };

        if artist_names.is_empty() {
            self.set_status(
                "No artist information available".to_string(),
                StatusLevel::Error,
            );
            return;
        }

        if artist_names.len() == 1 {
            let name = artist_names[0].clone();
            self.artist_selection.searching_for = Some(name.clone());
            let _ = self.api_tx.send(ApiRequest::SearchArtists { query: name });
        } else {
            self.artist_selection.artist_names = artist_names;
            self.artist_selection.selected = 0;
            self.artist_selection.active = true;
        }
    }

    pub fn open_selected_artist_from_selection(&mut self) {
        if let Some(name) = self
            .artist_selection
            .artist_names
            .get(self.artist_selection.selected)
            .cloned()
        {
            self.artist_selection.active = false;
            self.artist_selection.searching_for = Some(name.clone());
            self.artist_selection.artist_names.clear();
            let _ = self.api_tx.send(ApiRequest::SearchArtists { query: name });
        }
    }

    /// Play the selected artist, album, or playlist when Space is pressed.
    /// Returns true if playback started or a load was initiated.
    pub fn play_selected_collection(&mut self) -> bool {
        if let Some(view) = self.view_stack.last() {
            match view {
                View::AlbumDetail(id) => {
                    if let Some(detail) = self.detail_cache.albums.get(id) {
                        if !detail.tracks.items.is_empty() {
                            let idx = detail.tracks.selected;
                            let tracks = detail.tracks.items.clone();
                            self.play_tracks(tracks, idx);
                            return true;
                        }
                    }
                    return false;
                }
                View::PlaylistDetail(uuid) => {
                    if let Some(detail) = self.detail_cache.playlists.get(uuid) {
                        if !detail.tracks.items.is_empty() {
                            let idx = detail.tracks.selected;
                            let tracks = detail.tracks.items.clone();
                            self.play_playlist_tracks(tracks, idx, uuid.clone());
                            return true;
                        }
                    }
                    return false;
                }
                View::ArtistDetail(id) => {
                    if let Some(detail) = self.detail_cache.artists.get(id) {
                        if detail.focus == ArtistDetailFocus::Tracks
                            && !detail.tracks.items.is_empty()
                        {
                            let idx = detail.tracks.selected;
                            let tracks = detail.tracks.items.clone();
                            self.play_tracks(tracks, idx);
                            return true;
                        }
                    }
                    return false;
                }
            }
        }

        match self.current_tab {
            Tab::Artists => {
                let Some(artist) = self.artists.selected_item().cloned() else { return false };
                if let Some(detail) = self.detail_cache.artists.get(&artist.id) {
                    if !detail.tracks.items.is_empty() {
                        self.play_tracks(detail.tracks.items.clone(), 0);
                        return true;
                    }
                }
                let name = artist.name.clone();
                let artist_id = artist.id;
                self.pending_play = Some(PendingPlay::Artist(artist_id));
                self.ensure_artist_detail(artist);
                let _ = self.api_tx.send(ApiRequest::LoadArtistTopTracks {
                    artist_id,
                    next_link: None,
                });
                self.set_status(format!("Loading {name}…"), StatusLevel::Info);
                true
            }
            Tab::Albums => {
                let Some(album) = self.fav_albums.selected_item().cloned() else { return false };
                if let Some(detail) = self.detail_cache.albums.get(&album.id) {
                    if !detail.tracks.items.is_empty() {
                        self.play_tracks(detail.tracks.items.clone(), 0);
                        return true;
                    }
                }
                let title = album.title.clone();
                let album_id = album.id;
                self.pending_play = Some(PendingPlay::Album(album_id));
                self.ensure_album_detail(album);
                let _ = self.api_tx.send(ApiRequest::LoadAlbumDetails { album_id });
                self.set_status(format!("Loading {title}…"), StatusLevel::Info);
                true
            }
            Tab::Playlists => {
                let Some(playlist) = self.playlists.selected_item().cloned() else { return false };
                if let Some(detail) = self.detail_cache.playlists.get(&playlist.uuid) {
                    if !detail.tracks.items.is_empty() {
                        self.play_playlist_tracks(
                            detail.tracks.items.clone(),
                            0,
                            playlist.uuid.clone(),
                        );
                        return true;
                    }
                }
                let title = playlist.title.clone();
                let uuid = playlist.uuid.clone();
                self.pending_play = Some(PendingPlay::Playlist {
                    uuid: uuid.clone(),
                    from_home: false,
                });
                self.ensure_playlist_detail(playlist);
                let _ = self.api_tx.send(ApiRequest::LoadPlaylistDetails {
                    uuid,
                    next_link: None,
                });
                self.set_status(format!("Loading {title}…"), StatusLevel::Info);
                true
            }
            Tab::Home => {
                let playlist = match self.home_section_focus {
                    HomeSectionFocus::NewReleases => self.home_new_releases.selected_item().cloned(),
                    HomeSectionFocus::DailyMixes => self.home_daily_mixes.selected_item().cloned(),
                    HomeSectionFocus::DiscoveryMixes => self.home_discovery_mixes.selected_item().cloned(),
                };
                let Some(playlist) = playlist else { return false };
                self.pending_play = Some(PendingPlay::Playlist {
                    uuid: playlist.uuid.clone(),
                    from_home: true,
                });
                let _ = self.api_tx.send(ApiRequest::LoadMixTracks {
                    uuid: playlist.uuid,
                    offset: 0,
                });
                self.set_status(format!("Loading {}…", playlist.title), StatusLevel::Info);
                true
            }
            _ => false,
        }
    }
}
