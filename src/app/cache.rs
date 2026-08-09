// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2025 Ryan Cohan

use std::collections::HashMap;

use crate::api::models::{Album, Artist, Playlist};

use super::{
    AlbumDetail, App, ArtistDetail, ArtistDetailFocus, PlaylistDetail, StatefulList,
};

#[derive(Default)]
pub struct DetailCache {
    pub artists: HashMap<u64, ArtistDetail>,
    pub albums: HashMap<u64, AlbumDetail>,
    pub playlists: HashMap<String, PlaylistDetail>,
}

impl App {
    pub(crate) fn artist_detail_complete(detail: &ArtistDetail) -> bool {
        detail.tracks.exhausted
            && detail.albums.exhausted
            && detail.eps.exhausted
            && detail.singles.exhausted
            && !detail.tracks.loading
            && !detail.albums.loading
            && !detail.eps.loading
            && !detail.singles.loading
            && !detail.bio_loading
            && !detail.art_loading
    }

    pub(crate) fn album_detail_complete(detail: &AlbumDetail) -> bool {
        detail.tracks.exhausted && !detail.tracks.loading && !detail.art_loading
    }

    pub(crate) fn playlist_detail_complete(detail: &PlaylistDetail) -> bool {
        detail.tracks.exhausted && !detail.tracks.loading && !detail.art_loading
    }

    /// Insert a loading shell if missing. Returns true if API fetch is needed.
    pub(crate) fn ensure_artist_detail(&mut self, artist: Artist) -> bool {
        use std::collections::hash_map::Entry;

        let id = artist.id;
        match self.detail_cache.artists.entry(id) {
            Entry::Vacant(e) => {
                e.insert(new_artist_detail(artist));
                true
            }
            Entry::Occupied(e) => !Self::artist_detail_complete(e.into_mut()),
        }
    }

    /// Insert a loading shell if missing. Returns true if API fetch is needed.
    pub(crate) fn ensure_album_detail(&mut self, album: Album) -> bool {
        use std::collections::hash_map::Entry;

        let id = album.id;
        match self.detail_cache.albums.entry(id) {
            Entry::Vacant(e) => {
                e.insert(new_album_detail(album));
                true
            }
            Entry::Occupied(e) => !Self::album_detail_complete(e.into_mut()),
        }
    }

    /// Insert a loading shell if missing. Returns true if API fetch is needed.
    pub(crate) fn ensure_playlist_detail(&mut self, playlist: Playlist) -> bool {
        use std::collections::hash_map::Entry;

        let uuid = playlist.uuid.clone();
        match self.detail_cache.playlists.entry(uuid) {
            Entry::Vacant(e) => {
                e.insert(new_playlist_detail(playlist));
                true
            }
            Entry::Occupied(e) => !Self::playlist_detail_complete(e.into_mut()),
        }
    }

    pub(crate) fn reset_playlist_detail(&mut self, playlist: Playlist) {
        self.detail_cache
            .playlists
            .insert(playlist.uuid.clone(), new_playlist_detail(playlist));
    }
}

fn new_artist_detail(artist: Artist) -> ArtistDetail {
    let art_loading = artist.picture.is_some();
    ArtistDetail {
        artist,
        tracks: StatefulList {
            loading: true,
            ..StatefulList::default()
        },
        albums: StatefulList {
            loading: true,
            ..StatefulList::default()
        },
        eps: StatefulList {
            loading: true,
            ..StatefulList::default()
        },
        singles: StatefulList {
            loading: true,
            ..StatefulList::default()
        },
        focus: ArtistDetailFocus::Tracks,
        art_bytes: None,
        art_loading,
        bio: None,
        bio_loading: true,
        bio_scroll: 0,
    }
}

fn new_album_detail(album: Album) -> AlbumDetail {
    AlbumDetail {
        album,
        tracks: StatefulList {
            loading: true,
            ..StatefulList::default()
        },
        art_bytes: None,
        art_loading: true,
    }
}

fn new_playlist_detail(playlist: Playlist) -> PlaylistDetail {
    PlaylistDetail {
        playlist,
        tracks: StatefulList {
            loading: true,
            ..StatefulList::default()
        },
        art_bytes: None,
        art_loading: true,
        pagination_cursor: None,
    }
}
