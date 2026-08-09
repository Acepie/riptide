// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2025 Ryan Cohan

use crate::api::ApiRequest;
use super::{App, View};

impl App {
    pub fn load_more_artist_top_tracks(&mut self) {
        let Some(View::ArtistDetail(artist_id)) = self.view_stack.last() else { return };
        let artist_id = *artist_id;
        let Some(detail) = self.detail_cache.artists.get_mut(&artist_id) else { return };
        if detail.tracks.trigger_load_more("artist top tracks", artist_id) {
            let next_link = detail.tracks.pagination_cursor.clone();
            let _ = self.api_tx.send(ApiRequest::LoadArtistTopTracks { artist_id, next_link });
        }
    }

    pub fn load_more_artist_albums(&mut self) {
        let Some(View::ArtistDetail(artist_id)) = self.view_stack.last() else { return };
        let artist_id = *artist_id;
        let Some(detail) = self.detail_cache.artists.get_mut(&artist_id) else { return };
        if detail.albums.trigger_load_more("artist albums", artist_id) {
            if let Some(next_link) = detail.albums.pagination_cursor.clone() {
                let _ = self.api_tx.send(ApiRequest::LoadArtistAlbumsPage { artist_id, next_link });
            }
        }
    }

    pub fn load_more_artist_eps(&mut self) {
        let Some(View::ArtistDetail(artist_id)) = self.view_stack.last() else { return };
        let artist_id = *artist_id;
        let Some(detail) = self.detail_cache.artists.get_mut(&artist_id) else { return };
        if detail.eps.trigger_load_more("artist EPs", artist_id) {
            if let Some(next_link) = detail.eps.pagination_cursor.clone() {
                let _ = self.api_tx.send(ApiRequest::LoadArtistAlbumsPage { artist_id, next_link });
            }
        }
    }

    pub fn load_more_artist_singles(&mut self) {
        let Some(View::ArtistDetail(artist_id)) = self.view_stack.last() else { return };
        let artist_id = *artist_id;
        let Some(detail) = self.detail_cache.artists.get_mut(&artist_id) else { return };
        if detail.singles.trigger_load_more("artist singles", artist_id) {
            if let Some(next_link) = detail.singles.pagination_cursor.clone() {
                let _ = self.api_tx.send(ApiRequest::LoadArtistAlbumsPage { artist_id, next_link });
            }
        }
    }

    pub fn load_more_playlist_tracks(&mut self) {
        let Some(View::PlaylistDetail(uuid)) = self.view_stack.last() else { return };
        let uuid = uuid.clone();
        let Some(detail) = self.detail_cache.playlists.get_mut(&uuid) else { return };
        if detail.tracks.trigger_load_more("playlist tracks", &uuid) {
            if let Some(next_link) = detail.pagination_cursor.clone() {
                let _ = self.api_tx.send(ApiRequest::LoadPlaylistDetails { uuid, next_link: Some(next_link) });
            }
        }
    }

    pub fn load_artists(&mut self) {
        if self.artists.loading || self.artists.exhausted { return; }
        self.artists.loading = true;
        let _ = self.api_tx.send(ApiRequest::LoadArtists {
            next_link: self.artists.pagination_cursor.clone(),
        });
    }

    pub fn load_fav_albums(&mut self) {
        if self.fav_albums.loading || self.fav_albums.exhausted { return; }
        self.fav_albums.loading = true;
        let _ = self.api_tx.send(ApiRequest::LoadFavAlbums { next_link: self.fav_albums.pagination_cursor.clone() });
    }

    pub fn load_playlists(&mut self) {
        if self.playlists.loading || self.playlists.exhausted { return; }
        self.playlists.loading = true;
        let _ = self.api_tx.send(ApiRequest::LoadPlaylists { next_link: self.playlists.pagination_cursor.clone() });
    }

    pub fn load_favorites(&mut self) {
        if self.favorites.loading || self.favorites.exhausted { return; }
        self.favorites.loading = true;
        let _ = self.api_tx.send(ApiRequest::LoadFavorites {
            next_link: self.favorites.pagination_cursor.clone(),
        });
    }

    pub fn load_more_search_artists(&mut self) {
        if let Some(cursor) = self.search.artists_cursor.clone() {
            if !self.search.artists_loading {
                self.search.artists_loading = true;
                let _ = self.api_tx.send(ApiRequest::LoadMoreSearchArtists {
                    query: self.search.query.clone(),
                    cursor,
                });
            }
        }
    }

    pub fn load_more_search_tracks(&mut self) {
        if let Some(cursor) = self.search.tracks_cursor.clone() {
            if !self.search.tracks_loading {
                self.search.tracks_loading = true;
                let _ = self.api_tx.send(ApiRequest::LoadMoreSearchTracks {
                    query: self.search.query.clone(),
                    cursor,
                });
            }
        }
    }

    pub fn load_more_search_playlists(&mut self) {
        if let Some(cursor) = self.search.playlists_cursor.clone() {
            if !self.search.playlists_loading {
                self.search.playlists_loading = true;
                let _ = self.api_tx.send(ApiRequest::LoadMoreSearchPlaylists {
                    query: self.search.query.clone(),
                    cursor,
                });
            }
        }
    }

    pub fn clear_now_playing_metadata(&mut self) {
        self.now_playing.art_bytes = None;
        self.now_playing.lyrics_synced.clear();
        self.now_playing.lyrics_plain.clear();
        self.now_playing.art_loading = false;
        self.now_playing.lyrics_loading = false;
    }

    pub fn fetch_now_playing_metadata(&mut self) {
        self.clear_now_playing_metadata();

        let (album_id, cover_id) = match &self.now_playing.track {
            Some(t) => (t.album.id, t.album.cover.clone()),
            None => return,
        };

        if album_id == 0 {
            tracing::warn!("Cannot fetch Now Playing art: invalid album ID 0");
            return;
        }

        if let Some(cover_id) = cover_id {
            self.now_playing.art_loading = true;
            let _ = self.api_tx.send(ApiRequest::FetchAlbumArt { album_id, cover_id });
        } else {
            self.now_playing.art_loading = true;
            let _ = self.api_tx.send(ApiRequest::LoadAlbumDetails { album_id });
        }

        if let Some(track) = &self.now_playing.track {
            let track_id = track.id;
            self.now_playing.lyrics_loading = true;
            let _ = self.api_tx.send(ApiRequest::FetchLyrics { track_id });
        }
    }
}
