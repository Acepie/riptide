// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2025 Ryan Cohan

pub mod auth;
pub mod client;
pub mod models;
pub mod radio;

use std::sync::Arc;
use tokio::sync::mpsc;

use client::ApiClient;
use models::*;

// ── Request / Response types ──────────────────────────────────────────────────

#[derive(Debug)]
pub enum ApiRequest {
    LoadArtists { next_link: Option<String> },
    LoadPlaylists { next_link: Option<String> },
    LoadFavorites { next_link: Option<String> },
    LoadFavAlbums { next_link: Option<String> },
    LoadArtistTopTracks { artist_id: u64, next_link: Option<String> },
    LoadArtistAlbums { artist_id: u64, next_link: Option<String> },
    LoadArtistAlbumsPage { artist_id: u64, next_link: String },
    LoadArtistDetails { artist_id: u64 },
    LoadArtistBio { artist_id: u64 },
    LoadAlbumDetails { album_id: u64 },
    FetchAlbumArt { album_id: u64, cover_id: String },
    FetchArtistArt { artist_id: u64, picture_id: String },
    FetchPlaylistArt { uuid: String },
    LoadPlaylistDetails { uuid: String, next_link: Option<String> },
    LoadMixTracks { uuid: String, offset: u32 },
    Search { query: String },
    LoadMoreSearchArtists { query: String, cursor: String },
    LoadMoreSearchTracks { query: String, cursor: String },
    LoadMoreSearchPlaylists { query: String, cursor: String },
    ResolveStreamUrl { track_id: u64 },
    FetchLyrics { track_id: u64 },
    FavoriteTrack { track_id: u64 },
    FollowArtist { artist_id: u64 },
    UnfavoriteTrack { track_id: u64 },
    UnfollowArtist { artist_id: u64 },
    FavoriteAlbum { album_id: u64 },
    UnfavoriteAlbum { album_id: u64 },
    SavePlaylist { uuid: String },
    RemovePlaylist { uuid: String },
    TrackRadio { track_id: u64 },
    ArtistRadio { artist_id: u64 },
    SearchArtists { query: String },
    LoadDailyMixes,
    LoadDiscoveryMixes,
    LoadNewReleases,
}

#[derive(Debug)]
pub enum ApiResponse {
    Artists(Vec<Artist>, u32 /* total */, Option<String> /* next_link */),
    Playlists(Vec<Playlist>, u32, Option<String>),
    Favorites(Vec<Track>, u32, Option<String>),
    ArtistTopTracks { artist_id: u64, tracks: Vec<Track>, next_link: Option<String> },
    ArtistAlbumsPage { artist_id: u64, albums: Vec<Album>, eps: Vec<Album>, singles: Vec<Album>, next_link: Option<String> },
    ArtistDetails { artist_id: u64, albums: Vec<Album>, eps: Vec<Album>, singles: Vec<Album>, next_link: Option<String>, profile_art: Option<String> },
    AlbumDetails { album: Album, tracks: Vec<Track> },
    AlbumArt { album_id: u64, image_data: Vec<u8> },
    ArtistArt { artist_id: u64, image_data: Vec<u8> },
    PlaylistArt { uuid: String, image_data: Vec<u8> },
    ArtistBio { artist_id: u64, text: String },
    PlaylistDetails { playlist: Playlist, tracks: Vec<Track>, next_link: Option<String> },
    PlaylistTracks { uuid: String, tracks: Vec<Track>, total: u32 },
    SearchResults(Box<SearchResponse>),
    MoreSearchArtists { artists: Vec<Artist>, cursor: Option<String> },
    MoreSearchTracks { tracks: Vec<Track>, cursor: Option<String> },
    MoreSearchPlaylists { playlists: Vec<Playlist>, cursor: Option<String> },
    StreamUrl { track_id: u64, url: String },
    Lyrics {
        track_id: u64,
        /// LRC-parsed timed lines (secs, text). Empty when unavailable.
        synced: Vec<(f64, String)>,
        /// Plain-text lines, used only when `synced` is empty.
        plain: Vec<String>,
    },
    FavoriteAdded,
    ArtistFollowed,
    FavoriteRemoved { track_id: u64 },
    ArtistUnfollowed { artist_id: u64 },
    FavAlbums(Vec<Album>, u32, Option<String>),
    AlbumFavorited,
    AlbumUnfavorited { album_id: u64 },
    PlaylistSaved,
    PlaylistRemoved { uuid: String },
    RadioTracks { tracks: Vec<Track> },
    SearchedArtists(Vec<Artist>),
    DailyMixes(Vec<Playlist>),
    DiscoveryMixes(Vec<Playlist>),
    NewReleases(Vec<Playlist>),
    Error(String),
}

// ── Worker ────────────────────────────────────────────────────────────────────

pub struct ApiWorker {
    client: Arc<ApiClient>,
    rx: mpsc::UnboundedReceiver<ApiRequest>,
    tx: mpsc::UnboundedSender<ApiResponse>,
}

impl ApiWorker {
    pub fn new(
        config: Config,
        rx: mpsc::UnboundedReceiver<ApiRequest>,
        tx: mpsc::UnboundedSender<ApiResponse>,
    ) -> Self {
        Self {
            client: Arc::new(ApiClient::new(config)),
            rx,
            tx,
        }
    }

    pub async fn run(mut self) {
        while let Some(req) = self.rx.recv().await {
            let client = Arc::clone(&self.client);
            let tx = self.tx.clone();

            tokio::spawn(async move {
                let resp = handle_request(client, req).await;
                let _ = tx.send(resp);
            });
        }
    }
}

async fn handle_request(client: Arc<ApiClient>, req: ApiRequest) -> ApiResponse {
    match req {
        ApiRequest::LoadArtists { next_link } => match client.get_favorite_artists(next_link).await {
            Ok((page, next)) => {
                ApiResponse::Artists(page.items, page.total, next)
            }
            Err(e) => ApiResponse::Error(e.to_string()),
        },

        ApiRequest::LoadPlaylists { next_link } => {
            match client.get_playlists_v2(next_link).await {
                Ok((playlists, total, next_link)) => ApiResponse::Playlists(playlists, total, next_link),
                Err(e) => ApiResponse::Error(format!("playlists: {e}")),
            }
        }

        ApiRequest::LoadFavAlbums { next_link } => match client.get_favorite_albums_v2(next_link).await {
            Ok((albums, total, next_link)) => ApiResponse::FavAlbums(albums, total, next_link),
            Err(e) => ApiResponse::Error(e.to_string()),
        },

        ApiRequest::LoadFavorites { next_link } => match client.get_favorite_tracks(next_link, 50).await {
            Ok((page, next_link)) => {
                let tracks = page.items.into_iter().map(|e| {
                    let mut item = e.item;
                    item.added_at = e.created;
                    item
                }).collect();
                ApiResponse::Favorites(tracks, page.total, next_link)
            }
            Err(e) => ApiResponse::Error(e.to_string()),
        },

        ApiRequest::LoadArtistTopTracks { artist_id, next_link } => {
            match client.get_artist_top_tracks(artist_id, next_link).await {
                Ok((tracks, next)) => ApiResponse::ArtistTopTracks { artist_id, tracks, next_link: next },
                Err(e) => ApiResponse::Error(format!("top tracks: {e}")),
            }
        }

        ApiRequest::LoadArtistAlbums { artist_id, next_link } => {
            match client.get_artist_albums(artist_id, next_link).await {
                Ok((albums, eps, singles, next)) => ApiResponse::ArtistAlbumsPage { artist_id, albums, eps, singles, next_link: next },
                Err(e) => ApiResponse::Error(format!("artist albums: {e}")),
            }
        }

        ApiRequest::LoadArtistAlbumsPage { artist_id, next_link } => {
            match client.get_artist_albums_page(next_link).await {
                Ok((albums, eps, singles, next)) => ApiResponse::ArtistAlbumsPage { artist_id, albums, eps, singles, next_link: next },
                Err(e) => ApiResponse::Error(format!("artist albums: {e}")),
            }
        }

        ApiRequest::LoadArtistDetails { artist_id } => {
            match client.get_artist_details(artist_id).await {
                Ok((albums, eps, singles, next_link, profile_art)) => ApiResponse::ArtistDetails { artist_id, albums, eps, singles, next_link, profile_art },
                Err(e) => ApiResponse::Error(format!("artist details: {e}")),
            }
        }

        ApiRequest::LoadArtistBio { artist_id } => {
            // A missing bio (404 or empty) is not an error — return empty string.
            let raw = match client.get_artist_bio(artist_id).await {
                Ok(resp) => resp.text
                    .or(resp.summary)
                    .unwrap_or_default(),
                Err(_) => String::new(),
            };
            let text = strip_wimplinks(&raw);
            ApiResponse::ArtistBio { artist_id, text }
        }

        ApiRequest::LoadAlbumDetails { album_id } => {
            match client.get_album_v2(album_id).await {
                Ok((album, tracks, _next_link)) => ApiResponse::AlbumDetails { album, tracks },
                Err(e) => ApiResponse::Error(format!("album details: {e}")),
            }
        }

        ApiRequest::FetchAlbumArt { album_id, cover_id } => {
            let url = if cover_id.starts_with("http") {
                cover_id.clone()
            } else {
                format!("https://resources.tidal.com/images/{}/320x320.jpg", cover_id.replace('-', "/"))
            };
            match client.fetch_bytes(&url).await {
                Ok(data) => ApiResponse::AlbumArt { album_id, image_data: data },
                Err(e) => ApiResponse::Error(format!("album art: {e}")),
            }
        }

        ApiRequest::FetchArtistArt { artist_id, picture_id } => {
            let url = if picture_id.starts_with("http") {
                picture_id.clone()
            } else {
                format!("https://resources.tidal.com/images/{}/320x320.jpg", picture_id.replace('-', "/"))
            };
            tracing::debug!("Fetching artist art from: {}", url);
            match client.fetch_bytes(&url).await {
                Ok(data) => ApiResponse::ArtistArt { artist_id, image_data: data },
                Err(e) => ApiResponse::Error(format!("artist art: {e}")),
            }
        }

        ApiRequest::FetchPlaylistArt { uuid } => {
            match client.get_playlist_cover_art(&uuid).await {
                Ok(Some(url)) => {
                    tracing::debug!("Fetching playlist art from: {}", url);
                    match client.fetch_bytes(&url).await {
                        Ok(data) => ApiResponse::PlaylistArt { uuid, image_data: data },
                        Err(e) => ApiResponse::Error(format!("playlist art: {e}")),
                    }
                }
                Ok(None) => {
                    tracing::debug!("No playlist cover art found for: {}", uuid);
                    ApiResponse::PlaylistArt { uuid, image_data: Vec::new() }
                }
                Err(e) => ApiResponse::Error(format!("playlist cover art: {e}")),
            }
        }

        ApiRequest::LoadPlaylistDetails { uuid, next_link } => {
            match client.get_playlist_v2(&uuid, next_link).await {
                Ok((playlist, tracks, next_link)) => ApiResponse::PlaylistDetails { playlist, tracks, next_link },
                Err(e) => ApiResponse::Error(format!("playlist details: {e}")),
            }
        }

        ApiRequest::LoadMixTracks { uuid, offset } => {
            match client.get_mix_tracks(&uuid, offset).await {
                Ok((tracks, total)) => ApiResponse::PlaylistTracks {
                    uuid,
                    tracks,
                    total,
                },
                Err(e) => ApiResponse::Error(e.to_string()),
            }
        }

        ApiRequest::Search { query } => match client.search(&query, 20).await {
            Ok(results) => ApiResponse::SearchResults(Box::new(results)),
            Err(e) => ApiResponse::Error(e.to_string()),
        },

        ApiRequest::LoadMoreSearchArtists { query: _query, cursor } => match client.search_more_artists(&cursor).await {
            Ok((artists, cursor)) => ApiResponse::MoreSearchArtists { artists, cursor },
            Err(e) => ApiResponse::Error(e.to_string()),
        },

        ApiRequest::LoadMoreSearchTracks { query: _query, cursor } => match client.search_more_tracks(&cursor).await {
            Ok((tracks, cursor)) => ApiResponse::MoreSearchTracks { tracks, cursor },
            Err(e) => ApiResponse::Error(e.to_string()),
        },

        ApiRequest::LoadMoreSearchPlaylists { query: _query, cursor } => match client.search_more_playlists(&cursor).await {
            Ok((playlists, cursor)) => ApiResponse::MoreSearchPlaylists { playlists, cursor },
            Err(e) => ApiResponse::Error(e.to_string()),
        },

        ApiRequest::ResolveStreamUrl { track_id } => {
            match client.get_stream_url(track_id).await {
                Ok(url) => ApiResponse::StreamUrl { track_id, url },
                Err(e) => ApiResponse::Error(e.to_string()),
            }
        }

        ApiRequest::FavoriteTrack { track_id } => match client.add_favorite_track(track_id).await {
            Ok(()) => ApiResponse::FavoriteAdded,
            Err(e) => ApiResponse::Error(format!("favorite: {e}")),
        },

        ApiRequest::FollowArtist { artist_id } => match client.follow_artist(artist_id).await {
            Ok(()) => ApiResponse::ArtistFollowed,
            Err(e) => ApiResponse::Error(format!("follow: {e}")),
        },

        ApiRequest::UnfavoriteTrack { track_id } => match client.remove_favorite_track(track_id).await {
            Ok(()) => ApiResponse::FavoriteRemoved { track_id },
            Err(e) => ApiResponse::Error(format!("unfavorite: {e}")),
        },

        ApiRequest::UnfollowArtist { artist_id } => match client.unfollow_artist(artist_id).await {
            Ok(()) => ApiResponse::ArtistUnfollowed { artist_id },
            Err(e) => ApiResponse::Error(format!("unfollow: {e}")),
        },

        ApiRequest::FavoriteAlbum { album_id } => match client.add_favorite_album(album_id).await {
            Ok(()) => ApiResponse::AlbumFavorited,
            Err(e) => ApiResponse::Error(format!("favorite album: {e}")),
        },

        ApiRequest::UnfavoriteAlbum { album_id } => match client.remove_favorite_album(album_id).await {
            Ok(()) => ApiResponse::AlbumUnfavorited { album_id },
            Err(e) => ApiResponse::Error(format!("unfavorite album: {e}")),
        },

        ApiRequest::SavePlaylist { uuid } => match client.save_playlist(&uuid).await {
            Ok(()) => ApiResponse::PlaylistSaved,
            Err(e) => ApiResponse::Error(format!("save playlist: {e}")),
        },

        ApiRequest::RemovePlaylist { uuid } => match client.remove_playlist(&uuid).await {
            Ok(()) => ApiResponse::PlaylistRemoved { uuid },
            Err(e) => ApiResponse::Error(format!("remove playlist: {e}")),
        },

        ApiRequest::TrackRadio { track_id } => {
            tracing::debug!("Starting track radio for track {}", track_id);
            match client.get_track_radio(track_id, 25).await {
                Ok(page) => ApiResponse::RadioTracks { tracks: page.items },
                Err(e) => ApiResponse::Error(format!("radio: {e}")),
            }
        },

        ApiRequest::ArtistRadio { artist_id } => {
            tracing::debug!("Starting artist radio for artist {}", artist_id);
            match client.get_artist_radio(artist_id, 25).await {
                Ok(page) => ApiResponse::RadioTracks { tracks: page.items },
                Err(e) => ApiResponse::Error(format!("radio: {e}")),
            }
        },

        ApiRequest::SearchArtists { query } => match client.search_artists(&query, 10).await {
            Ok(artists) => ApiResponse::SearchedArtists(artists),
            Err(e) => ApiResponse::Error(format!("search artists: {e}")),
        },

        ApiRequest::LoadDailyMixes => match client.get_daily_mixes().await {
            Ok(playlists) => ApiResponse::DailyMixes(playlists),
            Err(e) => ApiResponse::Error(format!("daily mixes: {e}")),
        },

        ApiRequest::LoadDiscoveryMixes => match client.get_discovery_mixes().await {
            Ok(playlists) => ApiResponse::DiscoveryMixes(playlists),
            Err(e) => ApiResponse::Error(format!("discovery mixes: {e}")),
        },

        ApiRequest::LoadNewReleases => match client.get_new_release_mixes().await {
            Ok(playlists) => ApiResponse::NewReleases(playlists),
            Err(e) => ApiResponse::Error(format!("new releases: {e}")),
        },

        ApiRequest::FetchLyrics { track_id } => {
            // A 404 (no lyrics) or any other error → return empty; never emit Error.
            let (synced, plain) = match client.get_track_lyrics(track_id).await {
                Ok(resp) => {
                    let synced = resp.subtitles.as_deref()
                        .filter(|s| !s.is_empty())
                        .map(parse_lrc)
                        .unwrap_or_default();
                    let plain = if synced.is_empty() {
                        resp.lyrics.as_deref().unwrap_or("").lines()
                            .map(str::to_string)
                            .filter(|l| !l.is_empty())
                            .collect()
                    } else {
                        Vec::new()
                    };
                    (synced, plain)
                }
                Err(_) => (Vec::new(), Vec::new()),
            };
            ApiResponse::Lyrics { track_id, synced, plain }
        }
    }
}

fn parse_lrc(s: &str) -> Vec<(f64, String)> {
    let mut lines = Vec::new();
    for raw in s.lines() {
        let raw = raw.trim();
        if !raw.starts_with('[') {
            continue;
        }
        let Some(close) = raw.find(']') else { continue };
        let tag = &raw[1..close];
        let text = raw[close + 1..].trim().to_string();
        if text.is_empty() {
            continue;
        }
        if let Some(secs) = parse_lrc_time(tag) {
            lines.push((secs, text));
        }
    }
    lines.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    lines
}

fn parse_lrc_time(s: &str) -> Option<f64> {
    let colon = s.find(':')?;
    let mins: f64 = s[..colon].parse().ok()?;
    let secs: f64 = s[colon + 1..].parse().ok()?;
    Some(mins * 60.0 + secs)
}

/// Strip Tidal's [wimpLink ...]...[/wimpLink] markup, keeping the inner text.
fn strip_wimplinks(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        if let Some(close) = rest.find(']') {
            rest = &rest[close + 1..];
        } else {
            break;
        }
    }
    out.push_str(rest);
    out
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── parse_lrc ─────────────────────────────────────────────────────────────

    #[test]
    fn parse_lrc_basic_timestamps() {
        let lines = parse_lrc("[00:01.00]Hello\n[00:02.50]World\n");
        assert_eq!(lines.len(), 2);
        assert!((lines[0].0 - 1.0).abs() < 0.01);
        assert_eq!(lines[0].1, "Hello");
        assert!((lines[1].0 - 2.5).abs() < 0.01);
        assert_eq!(lines[1].1, "World");
    }

    #[test]
    fn parse_lrc_sorts_out_of_order_lines() {
        let lines = parse_lrc("[00:03.00]Third\n[00:01.00]First\n[00:02.00]Second\n");
        assert_eq!(lines[0].1, "First");
        assert_eq!(lines[1].1, "Second");
        assert_eq!(lines[2].1, "Third");
    }

    #[test]
    fn parse_lrc_skips_empty_text() {
        let lines = parse_lrc("[00:01.00]\n[00:02.00]Real\n");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].1, "Real");
    }

    #[test]
    fn parse_lrc_ignores_metadata_tags() {
        // Tags like [ti:Title] have no parseable timestamp and should be dropped.
        let lines = parse_lrc("[ti:Title]\n[ar:Artist]\n[00:01.00]Lyric\n");
        assert_eq!(lines.len(), 1);
    }

    #[test]
    fn parse_lrc_empty_input_returns_empty() {
        assert!(parse_lrc("").is_empty());
    }

    #[test]
    fn parse_lrc_minutes_convert_correctly() {
        let lines = parse_lrc("[02:30.00]Line\n");
        assert!((lines[0].0 - 150.0).abs() < 0.01);
    }

    // ── strip_wimplinks ───────────────────────────────────────────────────────

    #[test]
    fn strip_wimplinks_removes_bracket_tags() {
        let result = strip_wimplinks("[wimpLink href=\"tidal://\"]Artist[/wimpLink]");
        assert_eq!(result, "Artist");
    }

    #[test]
    fn strip_wimplinks_no_tags_unchanged() {
        let s = "Plain biography text with no markup.";
        assert_eq!(strip_wimplinks(s), s);
    }

    #[test]
    fn strip_wimplinks_multiple_tags() {
        let result = strip_wimplinks("[a]Foo[/a] and [b]Bar[/b]");
        assert_eq!(result, "Foo and Bar");
    }

    #[test]
    fn strip_wimplinks_unclosed_tag_preserved() {
        // No closing ']' → the loop breaks and the remaining text (including '[')
        // is appended verbatim. Must not panic.
        let result = strip_wimplinks("Before [unclosed");
        assert_eq!(result, "Before [unclosed");
    }

    #[test]
    fn strip_wimplinks_empty_string() {
        assert_eq!(strip_wimplinks(""), "");
    }
}
