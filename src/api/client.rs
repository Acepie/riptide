// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2025 Ryan Cohan

use anyhow::{Context, Result};
use base64::Engine as _;
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use tokio::sync::RwLock;

use super::auth::refresh_token_async;
use super::models::*;

const BASE: &str = "https://api.tidal.com/v1";
const OPENAPI_BASE: &str = "https://openapi.tidal.com/v2";
const CLIENT_VERSION: &str = "2025.7.16";

const USER_AGENT: &str = "Mozilla/5.0 (Linux; Android 12; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/91.0.4472.114 Safari/537.36";

fn parse_iso_duration(s: &str) -> u32 {
    // Parse ISO 8601 duration format (e.g., "PT5M10S" = 5 min 10 sec = 310 sec)
    let s = s.trim_start_matches('P').trim_start_matches('T');
    let mut seconds = 0u32;
    let mut current_num = String::new();

    for ch in s.chars() {
        match ch {
            '0'..='9' => current_num.push(ch),
            'H' => {
                if let Ok(hours) = current_num.parse::<u32>() {
                    seconds += hours * 3600;
                }
                current_num.clear();
            }
            'M' => {
                if let Ok(minutes) = current_num.parse::<u32>() {
                    seconds += minutes * 60;
                }
                current_num.clear();
            }
            'S' => {
                if let Ok(secs) = current_num.parse::<u32>() {
                    seconds += secs;
                }
                current_num.clear();
            }
            _ => {}
        }
    }
    seconds
}

fn extract_artist_from_track(
    track_obj: &serde_json::Value,
    artist_map: &HashMap<String, serde_json::Value>,
) -> String {
    track_obj
        .get("relationships")
        .and_then(|v| v.get("artists"))
        .and_then(|v| v.get("data"))
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|v| v.get("id"))
        .and_then(|v| v.as_str())
        .and_then(|artist_id| artist_map.get(artist_id))
        .and_then(|artist_obj| artist_obj.get("attributes"))
        .and_then(|v| v.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("Unknown")
        .to_string()
}

fn extract_all_artists_from_track(
    track_obj: &serde_json::Value,
    artist_map: &HashMap<String, serde_json::Value>,
) -> Vec<ArtistRef> {
    track_obj
        .get("relationships")
        .and_then(|v| v.get("artists"))
        .and_then(|v| v.get("data"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|artist_ref| {
                    let artist_id = artist_ref.get("id")?.as_str()?;
                    let artist_obj = artist_map.get(artist_id)?;
                    let name = artist_obj
                        .get("attributes")?
                        .get("name")?
                        .as_str()?
                        .to_string();
                    Some(ArtistRef { name })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn build_artist_map(api_resp: &serde_json::Value) -> HashMap<String, serde_json::Value> {
    let mut artist_map = HashMap::new();
    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            if item.get("type").and_then(|v| v.as_str()) == Some("artists") {
                if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                    artist_map.insert(id.to_string(), item.clone());
                }
            }
        }
    }
    artist_map
}

fn parse_v2_playlist_tracks(api_resp: &serde_json::Value) -> Result<(Vec<Track>, u32)> {
    // Get track IDs from the playlist's items relationship
    let mut track_ids = Vec::new();
    if let Some(items_data) = api_resp.get("data")
        .and_then(|v| v.get("relationships"))
        .and_then(|v| v.get("items"))
        .and_then(|v| v.get("data"))
        .and_then(|v| v.as_array())
    {
        for item_ref in items_data {
            if let Some(track_id) = item_ref.get("id").and_then(|v| v.as_str()) {
                track_ids.push(track_id.to_string());
            }
        }
    }

    // Build a map of track IDs to track details from the included array
    let mut track_map = HashMap::new();
    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            if item.get("type").and_then(|v| v.as_str()) == Some("tracks") {
                if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                    track_map.insert(id.to_string(), item.clone());
                }
            }
        }
    }

    let artist_map = build_artist_map(api_resp);

    // Build a map of album IDs to album objects
    let mut album_map = HashMap::new();
    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            if item.get("type").and_then(|v| v.as_str()) == Some("albums") {
                if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                    album_map.insert(id.to_string(), item.clone());
                }
            }
        }
    }

    // Build a map of artwork IDs to artwork objects
    let mut artwork_map = HashMap::new();
    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            if item.get("type").and_then(|v| v.as_str()) == Some("artworks") {
                if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                    artwork_map.insert(id.to_string(), item.clone());
                }
            }
        }
    }

    let mut tracks = Vec::new();
    for track_id in track_ids {
        if let Some(track_obj) = track_map.get(&track_id) {
            if let Some(attrs) = track_obj.get("attributes").and_then(|v| v.as_object()) {
                if let Some(title) = attrs.get("title").and_then(|v| v.as_str()) {
                    if let Ok(id) = track_id.parse::<u64>() {
                        let duration = parse_iso_duration(
                            attrs.get("duration")
                                .and_then(|v| v.as_str())
                                .unwrap_or("PT0S")
                        );

                        let artist_name = extract_artist_from_track(track_obj, &artist_map);
                        let artists = extract_all_artists_from_track(track_obj, &artist_map);

                        // Extract audio quality and media metadata
                        let audio_quality = attrs.get("audioQuality").and_then(|v| v.as_str()).map(|s| s.to_string());
                        let media_metadata = attrs.get("mediaTags").and_then(|v| v.as_array()).map(|arr| {
                            let tags = arr.iter().filter_map(|v| v.as_str()).map(|s| s.to_string()).collect();
                            MediaMetadata { tags }
                        });

                        // Try to get album from relationships first (v2 API format)
                        let (album_title, album_cover) = if let Some(album_id) = track_obj.get("relationships")
                            .and_then(|v| v.get("albums"))
                            .and_then(|v| v.get("data"))
                            .and_then(|v| v.as_array())
                            .and_then(|arr| arr.first())
                            .and_then(|v| v.get("id"))
                            .and_then(|v| v.as_str())
                            .and_then(|album_id| album_map.get(album_id))
                        {
                            let title = album_id.get("attributes")
                                .and_then(|v| v.get("title"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("Unknown");

                            // Extract artwork URL from album relationships
                            let cover = album_id.get("relationships")
                                .and_then(|v| v.get("coverArt"))
                                .and_then(|v| v.get("data"))
                                .and_then(|v| v.as_array())
                                .and_then(|arr| arr.first())
                                .and_then(|v| v.get("id"))
                                .and_then(|v| v.as_str())
                                .and_then(|artwork_id| artwork_map.get(artwork_id))
                                .and_then(|artwork| artwork.get("attributes"))
                                .and_then(|v| v.get("files"))
                                .and_then(|v| v.as_array())
                                .and_then(|files| {
                                    files.iter().find(|f| {
                                        f.get("meta")
                                            .and_then(|m| m.get("width"))
                                            .and_then(|w| w.as_u64())
                                            == Some(320)
                                    })
                                })
                                .and_then(|file| file.get("href"))
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string());
                            (title, cover)
                        } else {
                            // Fallback to album object in track attributes (older format)
                            let album_title = attrs.get("album")
                                .and_then(|v| v.as_object())
                                .and_then(|obj| obj.get("title"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("Unknown");
                            (album_title, None)
                        };

                        tracks.push(Track {
                            id,
                            title: title.to_string(),
                            duration,
                            artist: Some(ArtistRef {
                                name: artist_name,
                            }),
                            artists,
                            album: Album {
                                id: 0,
                                title: album_title.to_string(),
                                number_of_tracks: None,
                                release_date: None,
                                cover: album_cover,
                                artist: None,
                                audio_quality: None,
                                media_metadata: None,
                                added_at: None,
                            },
                            audio_quality,
                            media_metadata,
                            added_at: None,
                        });
                    }
                }
            }
        }
    }

    let total = api_resp.get("meta")
        .and_then(|v| v.get("totalNumberOfItems"))
        .and_then(|v| v.as_u64())
        .unwrap_or(tracks.len() as u64) as u32;

    Ok((tracks, total))
}

fn parse_v2_favorite_tracks(api_resp: &serde_json::Value) -> Result<(Vec<Track>, u32, Option<String>)> {
    // Get track IDs and addedAt timestamps
    // Handle two response structures:
    // 1. Main collection endpoint: data.relationships.items.data
    // 2. Relationships endpoint: data (direct array)
    let mut track_ids_with_dates: Vec<(String, Option<String>)> = Vec::new();

    // Try the relationships structure first (main collection response)
    if let Some(items_data) = api_resp.get("data")
        .and_then(|v| v.get("relationships"))
        .and_then(|v| v.get("items"))
        .and_then(|v| v.get("data"))
        .and_then(|v| v.as_array())
    {
        for item_ref in items_data {
            if let Some(track_id) = item_ref.get("id").and_then(|v| v.as_str()) {
                let added_at = item_ref.get("meta")
                    .and_then(|v| v.get("addedAt"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                track_ids_with_dates.push((track_id.to_string(), added_at));
            }
        }
    }

    // Fall back to direct data array (relationships endpoint)
    if track_ids_with_dates.is_empty() {
        if let Some(items_data) = api_resp.get("data").and_then(|v| v.as_array()) {
            for item_ref in items_data {
                if let Some(track_id) = item_ref.get("id").and_then(|v| v.as_str()) {
                    let added_at = item_ref.get("meta")
                        .and_then(|v| v.get("addedAt"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    track_ids_with_dates.push((track_id.to_string(), added_at));
                }
            }
        }
    }

    // Build a map of track IDs to track details from the included array
    let mut track_map = HashMap::new();
    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            if item.get("type").and_then(|v| v.as_str()) == Some("tracks") {
                if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                    track_map.insert(id.to_string(), item.clone());
                }
            }
        }
    }

    let artist_map = build_artist_map(api_resp);

    // Build a map of album IDs to album objects
    let mut album_map = HashMap::new();
    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            if item.get("type").and_then(|v| v.as_str()) == Some("albums") {
                if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                    album_map.insert(id.to_string(), item.clone());
                }
            }
        }
    }

    // Build a map of artwork IDs to artwork objects
    let mut artwork_map = HashMap::new();
    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            if item.get("type").and_then(|v| v.as_str()) == Some("artworks") {
                if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                    artwork_map.insert(id.to_string(), item.clone());
                }
            }
        }
    }

    let mut tracks = Vec::new();
    for (track_id, added_at) in track_ids_with_dates {
        if let Some(track_obj) = track_map.get(&track_id) {
            if let Some(attrs) = track_obj.get("attributes").and_then(|v| v.as_object()) {
                if let Some(title) = attrs.get("title").and_then(|v| v.as_str()) {
                    if let Ok(id) = track_id.parse::<u64>() {
                        let duration = parse_iso_duration(
                            attrs.get("duration")
                                .and_then(|v| v.as_str())
                                .unwrap_or("PT0S")
                        );

                        let artist_name = extract_artist_from_track(track_obj, &artist_map);
                        let artists = extract_all_artists_from_track(track_obj, &artist_map);

                        // Extract audio quality and media metadata
                        let audio_quality = attrs.get("audioQuality").and_then(|v| v.as_str()).map(|s| s.to_string());
                        let media_metadata = attrs.get("mediaTags").and_then(|v| v.as_array()).map(|arr| {
                            let tags = arr.iter().filter_map(|v| v.as_str()).map(|s| s.to_string()).collect();
                            MediaMetadata { tags }
                        });

                        // Extract album from relationships
                        let album_id_str = track_obj.get("relationships")
                            .and_then(|v| v.get("albums"))
                            .and_then(|v| v.get("data"))
                            .and_then(|v| v.as_array())
                            .and_then(|arr| arr.first())
                            .and_then(|v| v.get("id"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("0");

                        let album_obj = track_obj.get("relationships")
                            .and_then(|v| v.get("albums"))
                            .and_then(|v| v.get("data"))
                            .and_then(|v| v.as_array())
                            .and_then(|arr| arr.first())
                            .and_then(|v| v.get("id"))
                            .and_then(|v| v.as_str())
                            .and_then(|album_id| album_map.get(album_id));

                        let (album_title, album_cover) = if let Some(album) = album_obj {
                            let title = album.get("attributes")
                                .and_then(|v| v.get("title"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("Unknown");

                            // Extract artwork URL from album relationships
                            let cover = album.get("relationships")
                                .and_then(|v| v.get("coverArt"))
                                .and_then(|v| v.get("data"))
                                .and_then(|v| v.as_array())
                                .and_then(|arr| arr.first())
                                .and_then(|v| v.get("id"))
                                .and_then(|v| v.as_str())
                                .and_then(|artwork_id| artwork_map.get(artwork_id))
                                .and_then(|artwork| artwork.get("attributes"))
                                .and_then(|v| v.get("files"))
                                .and_then(|v| v.as_array())
                                .and_then(|files| {
                                    files.iter().find(|f| {
                                        f.get("meta")
                                            .and_then(|m| m.get("width"))
                                            .and_then(|w| w.as_u64())
                                            == Some(320)
                                    })
                                })
                                .and_then(|file| file.get("href"))
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string());
                            (title, cover)
                        } else {
                            ("Unknown", None)
                        };

                        let album_id: u64 = album_id_str.parse().unwrap_or(0);

                        tracks.push(Track {
                            id,
                            title: title.to_string(),
                            duration,
                            artist: Some(ArtistRef {
                                name: artist_name,
                            }),
                            artists,
                            album: Album {
                                id: album_id,
                                title: album_title.to_string(),
                                number_of_tracks: None,
                                release_date: None,
                                cover: album_cover,
                                artist: None,
                                audio_quality: None,
                                media_metadata: None,
                                added_at: None,
                            },
                            audio_quality,
                            media_metadata,
                            added_at,
                        });
                    }
                }
            }
        }
    }

    let total = api_resp.get("data")
        .and_then(|v| v.get("attributes"))
        .and_then(|v| v.get("numberOfItems"))
        .and_then(|v| v.as_u64())
        .unwrap_or(tracks.len() as u64) as u32;

    // Try to get next_link from relationships (main collection response)
    let mut next_link = api_resp.get("data")
        .and_then(|v| v.get("relationships"))
        .and_then(|v| v.get("items"))
        .and_then(|v| v.get("links"))
        .and_then(|v| v.get("next"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    // Fall back to direct links (relationships endpoint)
    if next_link.is_none() {
        next_link = api_resp.get("links")
            .and_then(|v| v.get("next"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
    }

    Ok((tracks, total, next_link))
}

fn parse_v2_artist_top_tracks(api_resp: &serde_json::Value) -> Result<(Vec<Track>, Option<String>)> {
    // Get track IDs from the direct data array (relationships endpoint)
    let mut track_ids = Vec::new();
    if let Some(items_data) = api_resp.get("data").and_then(|v| v.as_array()) {
        for item_ref in items_data {
            if let Some(track_id) = item_ref.get("id").and_then(|v| v.as_str()) {
                track_ids.push(track_id.to_string());
            }
        }
    }

    // Build maps from included array
    let mut track_map = HashMap::new();
    let mut album_map = HashMap::new();
    let mut artwork_map = HashMap::new();
    let artist_map = build_artist_map(api_resp);

    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            let item_type = item.get("type").and_then(|v| v.as_str());
            if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                match item_type {
                    Some("tracks") => {
                        track_map.insert(id.to_string(), item.clone());
                    }
                    Some("albums") => {
                        album_map.insert(id.to_string(), item.clone());
                    }
                    Some("artworks") => {
                        artwork_map.insert(id.to_string(), item.clone());
                    }
                    _ => {}
                }
            }
        }
    }

    let mut tracks = Vec::new();
    for track_id in track_ids {
        if let Some(track_obj) = track_map.get(&track_id) {
            if let Some(attrs) = track_obj.get("attributes").and_then(|v| v.as_object()) {
                if let Some(title) = attrs.get("title").and_then(|v| v.as_str()) {
                    if let Ok(id) = track_id.parse::<u64>() {
                        let duration = parse_iso_duration(
                            attrs.get("duration")
                                .and_then(|v| v.as_str())
                                .unwrap_or("PT0S")
                        );

                        let artist_name = extract_artist_from_track(track_obj, &artist_map);
                        let artists = extract_all_artists_from_track(track_obj, &artist_map);

                        let audio_quality = attrs.get("audioQuality").and_then(|v| v.as_str()).map(|s| s.to_string());
                        let media_metadata = attrs.get("mediaTags").and_then(|v| v.as_array()).map(|arr| {
                            let tags = arr.iter().filter_map(|v| v.as_str()).map(|s| s.to_string()).collect();
                            MediaMetadata { tags }
                        });

                        // Extract album from relationships
                        let (album_title, album_cover) = if let Some(album_id) = track_obj.get("relationships")
                            .and_then(|v| v.get("albums"))
                            .and_then(|v| v.get("data"))
                            .and_then(|v| v.as_array())
                            .and_then(|arr| arr.first())
                            .and_then(|v| v.get("id"))
                            .and_then(|v| v.as_str())
                            .and_then(|album_id| album_map.get(album_id))
                        {
                            let title = album_id.get("attributes")
                                .and_then(|v| v.get("title"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("Unknown");

                            let cover = album_id.get("relationships")
                                .and_then(|v| v.get("coverArt"))
                                .and_then(|v| v.get("data"))
                                .and_then(|v| v.as_array())
                                .and_then(|arr| arr.first())
                                .and_then(|v| v.get("id"))
                                .and_then(|v| v.as_str())
                                .and_then(|artwork_id| artwork_map.get(artwork_id))
                                .and_then(|artwork| artwork.get("attributes"))
                                .and_then(|v| v.get("files"))
                                .and_then(|v| v.as_array())
                                .and_then(|files| {
                                    files.iter().find(|f| {
                                        f.get("meta")
                                            .and_then(|m| m.get("width"))
                                            .and_then(|w| w.as_u64())
                                            == Some(320)
                                    })
                                })
                                .and_then(|file| file.get("href"))
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string());
                            (title, cover)
                        } else {
                            ("Unknown", None)
                        };

                        tracks.push(Track {
                            id,
                            title: title.to_string(),
                            duration,
                            artist: Some(ArtistRef {
                                name: artist_name,
                            }),
                            artists,
                            album: Album {
                                id: 0,
                                title: album_title.to_string(),
                                number_of_tracks: None,
                                release_date: None,
                                cover: album_cover,
                                artist: None,
                                audio_quality: None,
                                media_metadata: None,
                                added_at: None,
                            },
                            audio_quality,
                            media_metadata,
                            added_at: None,
                        });
                    }
                }
            }
        }
    }

    let next_link = api_resp.get("links")
        .and_then(|v| v.get("next"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    Ok((tracks, next_link))
}

fn parse_v2_artist_details(api_resp: &serde_json::Value) -> Result<(Vec<Album>, Vec<Album>, Vec<Album>, Option<String>, Option<String>)> {
    // Build maps from included array
    let mut album_map = HashMap::new();
    let mut artwork_map = HashMap::new();

    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            let item_type = item.get("type").and_then(|v| v.as_str());
            if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                match item_type {
                    Some("albums") => {
                        album_map.insert(id.to_string(), item.clone());
                    }
                    Some("artworks") => {
                        artwork_map.insert(id.to_string(), item.clone());
                    }
                    _ => {}
                }
            }
        }
    }

    // Extract album IDs and next link from relationships
    let mut album_ids = Vec::new();
    let mut next_link = None;

    if let Some(albums_rel) = api_resp.get("data")
        .and_then(|v| v.get("relationships"))
        .and_then(|v| v.get("albums"))
    {
        if let Some(items_data) = albums_rel.get("data").and_then(|v| v.as_array()) {
            for item_ref in items_data {
                if let Some(album_id) = item_ref.get("id").and_then(|v| v.as_str()) {
                    album_ids.push(album_id.to_string());
                }
            }
        }

        // Get next link from albums relationship
        next_link = albums_rel.get("links")
            .and_then(|v| v.get("next"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
    }

    let mut albums = Vec::new();
    let mut eps = Vec::new();
    let mut singles = Vec::new();

    for album_id_str in album_ids {
        if let Some(album_obj) = album_map.get(&album_id_str) {
            if let Some(attrs) = album_obj.get("attributes").and_then(|v| v.as_object()) {
                let album_type = attrs.get("albumType").and_then(|v| v.as_str()).unwrap_or("");

                if let Some(title) = attrs.get("title").and_then(|v| v.as_str()) {
                    if let Ok(id) = album_id_str.parse::<u64>() {
                        let release_date = attrs.get("releaseDate").and_then(|v| v.as_str()).map(|s| s.to_string());
                        let number_of_tracks = attrs.get("numberOfItems").and_then(|v| v.as_u64()).map(|n| n as u32);
                        let audio_quality = attrs.get("audioQuality").and_then(|v| v.as_str()).map(|s| s.to_string());
                        let media_metadata = attrs.get("mediaTags").and_then(|v| v.as_array()).map(|arr| {
                            let tags = arr.iter().filter_map(|v| v.as_str()).map(|s| s.to_string()).collect();
                            MediaMetadata { tags }
                        });

                        // Extract cover art if available
                        let cover = album_obj.get("relationships")
                            .and_then(|v| v.get("coverArt"))
                            .and_then(|v| v.get("data"))
                            .and_then(|v| v.as_array())
                            .and_then(|arr| arr.first())
                            .and_then(|v| v.get("id"))
                            .and_then(|v| v.as_str())
                            .and_then(|artwork_id| artwork_map.get(artwork_id))
                            .and_then(|artwork| artwork.get("attributes"))
                            .and_then(|v| v.get("files"))
                            .and_then(|v| v.as_array())
                            .and_then(|files| {
                                files.iter().find(|f| {
                                    f.get("meta")
                                        .and_then(|m| m.get("width"))
                                        .and_then(|w| w.as_u64())
                                        == Some(320)
                                })
                            })
                            .and_then(|file| file.get("href"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());

                        let album = Album {
                            id,
                            title: title.to_string(),
                            number_of_tracks,
                            release_date,
                            cover,
                            artist: None,
                            audio_quality,
                            media_metadata,
                            added_at: None,
                        };

                        match album_type {
                            "ALBUM" => albums.push(album),
                            "EP" => eps.push(album),
                            "SINGLE" => singles.push(album),
                            _ => albums.push(album),
                        }
                    }
                }
            }
        }
    }

    // Extract profile art if available
    let profile_art = api_resp.get("data")
        .and_then(|v| v.get("relationships"))
        .and_then(|v| v.get("profileArt"))
        .and_then(|v| v.get("data"))
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|v| v.get("id"))
        .and_then(|v| v.as_str())
        .and_then(|artwork_id| artwork_map.get(artwork_id))
        .and_then(|artwork| artwork.get("attributes"))
        .and_then(|v| v.get("files"))
        .and_then(|v| v.as_array())
        .and_then(|files| {
            files.iter().find(|f| {
                f.get("meta")
                    .and_then(|m| m.get("width"))
                    .and_then(|w| w.as_u64())
                    == Some(320)
            })
        })
        .and_then(|file| file.get("href"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    Ok((albums, eps, singles, next_link, profile_art))
}

fn parse_v2_favorite_artists(api_resp: &serde_json::Value) -> Result<(Vec<Artist>, Option<String>)> {
    // Get artist IDs and addedAt timestamps
    // Handle two response structures:
    // 1. Main collection endpoint: data.relationships.items.data
    // 2. Relationships endpoint: data (direct array)
    let mut artist_ids_with_dates: Vec<(String, Option<String>)> = Vec::new();

    // Try the relationships structure first (main collection response)
    if let Some(items_data) = api_resp.get("data")
        .and_then(|v| v.get("relationships"))
        .and_then(|v| v.get("items"))
        .and_then(|v| v.get("data"))
        .and_then(|v| v.as_array())
    {
        for item_ref in items_data {
            if let Some(artist_id) = item_ref.get("id").and_then(|v| v.as_str()) {
                let added_at = item_ref.get("meta")
                    .and_then(|v| v.get("addedAt"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                artist_ids_with_dates.push((artist_id.to_string(), added_at));
            }
        }
    }

    // Fallback to direct data array (relationships endpoint response)
    if artist_ids_with_dates.is_empty() {
        if let Some(items_data) = api_resp.get("data").and_then(|v| v.as_array()) {
            for item_ref in items_data {
                if let Some(artist_id) = item_ref.get("id").and_then(|v| v.as_str()) {
                    let added_at = item_ref.get("meta")
                        .and_then(|v| v.get("addedAt"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    artist_ids_with_dates.push((artist_id.to_string(), added_at));
                }
            }
        }
    }

    // Build a map of artist IDs to artist objects from the included array
    let mut artist_map = HashMap::new();
    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            if item.get("type").and_then(|v| v.as_str()) == Some("artists") {
                if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                    artist_map.insert(id.to_string(), item.clone());
                }
            }
        }
    }

    let mut artists = Vec::new();
    for (artist_id, added_at) in artist_ids_with_dates {
        if let Some(artist_obj) = artist_map.get(&artist_id) {
            if let Some(attrs) = artist_obj.get("attributes").and_then(|v| v.as_object()) {
                if let Some(name) = attrs.get("name").and_then(|v| v.as_str()) {
                    if let Ok(id) = artist_id.parse::<u64>() {
                        artists.push(Artist {
                            id,
                            name: name.to_string(),
                            picture: None,
                            added_at,
                        });
                    }
                }
            }
        }
    }

    // Try to get next link from main collection structure first
    let mut next_link = api_resp.get("data")
        .and_then(|v| v.get("relationships"))
        .and_then(|v| v.get("items"))
        .and_then(|v| v.get("links"))
        .and_then(|v| v.get("next"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    // Fallback to direct links (relationships endpoint response)
    if next_link.is_none() {
        next_link = api_resp.get("links")
            .and_then(|v| v.get("next"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
    }

    Ok((artists, next_link))
}

fn parse_v2_favorite_albums(api_resp: &serde_json::Value) -> Result<(Vec<Album>, u32, Option<String>)> {
    // Get album IDs and addedAt timestamps from main collection response
    let mut album_ids_with_dates: Vec<(String, Option<String>)> = Vec::new();

    if let Some(items_data) = api_resp.get("data")
        .and_then(|v| v.get("relationships"))
        .and_then(|v| v.get("items"))
        .and_then(|v| v.get("data"))
        .and_then(|v| v.as_array())
    {
        for item_ref in items_data {
            if let Some(album_id) = item_ref.get("id").and_then(|v| v.as_str()) {
                let added_at = item_ref.get("meta")
                    .and_then(|v| v.get("addedAt"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                album_ids_with_dates.push((album_id.to_string(), added_at));
            }
        }
    }

    // Build maps from included array
    let mut album_map = HashMap::new();
    let mut artwork_map = HashMap::new();
    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            let item_type = item.get("type").and_then(|v| v.as_str());
            if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                match item_type {
                    Some("albums") => {
                        album_map.insert(id.to_string(), item.clone());
                    }
                    Some("artworks") => {
                        artwork_map.insert(id.to_string(), item.clone());
                    }
                    _ => {}
                }
            }
        }
    }

    let mut albums = Vec::new();
    for (album_id, added_at) in album_ids_with_dates {
        if let Some(album_obj) = album_map.get(&album_id) {
            if let Some(attrs) = album_obj.get("attributes").and_then(|v| v.as_object()) {
                if let Some(title) = attrs.get("title").and_then(|v| v.as_str()) {
                    if let Ok(id) = album_id.parse::<u64>() {
                        let release_date = attrs.get("releaseDate")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());

                        let number_of_tracks = attrs.get("numberOfItems")
                            .and_then(|v| v.as_u64())
                            .map(|n| n as u32);

                        let audio_quality = attrs.get("audioQuality")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());

                        let media_metadata = attrs.get("mediaTags").and_then(|v| v.as_array()).map(|arr| {
                            let tags = arr.iter()
                                .filter_map(|v| v.as_str())
                                .map(|s| s.to_string())
                                .collect();
                            MediaMetadata { tags }
                        });

                        // Extract artwork URL
                        let cover = album_obj.get("relationships")
                            .and_then(|v| v.get("artworks"))
                            .and_then(|v| v.get("data"))
                            .and_then(|v| v.as_array())
                            .and_then(|arr| arr.first())
                            .and_then(|v| v.get("id"))
                            .and_then(|v| v.as_str())
                            .and_then(|artwork_id| artwork_map.get(artwork_id))
                            .and_then(|artwork| artwork.get("attributes"))
                            .and_then(|v| v.get("files"))
                            .and_then(|v| v.as_array())
                            .and_then(|files| {
                                files.iter().find(|f| {
                                    f.get("meta")
                                        .and_then(|m| m.get("width"))
                                        .and_then(|w| w.as_u64())
                                        == Some(320)
                                })
                            })
                            .and_then(|file| file.get("href"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());

                        albums.push(Album {
                            id,
                            title: title.to_string(),
                            number_of_tracks,
                            release_date,
                            cover,
                            artist: None,
                            audio_quality,
                            media_metadata,
                            added_at,
                        });
                    }
                }
            }
        }
    }

    let total = api_resp.get("data")
        .and_then(|v| v.get("attributes"))
        .and_then(|v| v.get("numberOfItems"))
        .and_then(|v| v.as_u64())
        .unwrap_or(albums.len() as u64) as u32;

    let next_link = api_resp.get("data")
        .and_then(|v| v.get("relationships"))
        .and_then(|v| v.get("items"))
        .and_then(|v| v.get("links"))
        .and_then(|v| v.get("next"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    tracing::debug!("Parsed {} favorite albums, total: {}, has_next: {}", albums.len(), total, next_link.is_some());

    Ok((albums, total, next_link))
}

fn parse_v2_album_details(api_resp: &serde_json::Value) -> Result<(Album, Vec<Track>, Option<String>)> {
    // Extract album attributes
    let album_attrs = api_resp.get("data")
        .and_then(|v| v.get("attributes"))
        .and_then(|v| v.as_object())
        .ok_or_else(|| anyhow::anyhow!("Missing album attributes"))?;

    let album_id_str = api_resp.get("data")
        .and_then(|v| v.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or("0");
    let album_id: u64 = album_id_str.parse().unwrap_or(0);

    let title = album_attrs.get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("Unknown")
        .to_string();

    let release_date = album_attrs.get("releaseDate")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let number_of_tracks = album_attrs.get("numberOfItems")
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);

    let audio_quality = album_attrs.get("audioQuality")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let media_metadata = album_attrs.get("mediaTags").and_then(|v| v.as_array()).map(|arr| {
        let tags = arr.iter()
            .filter_map(|v| v.as_str())
            .map(|s| s.to_string())
            .collect();
        MediaMetadata { tags }
    });

    // Build maps from included array
    let mut track_map = HashMap::new();
    let mut artwork_map = HashMap::new();
    let artist_map = build_artist_map(api_resp);

    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            let item_type = item.get("type").and_then(|v| v.as_str());
            if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                match item_type {
                    Some("tracks") => {
                        track_map.insert(id.to_string(), item.clone());
                    }
                    Some("artworks") => {
                        artwork_map.insert(id.to_string(), item.clone());
                    }
                    _ => {}
                }
            }
        }
    }

    // Extract track IDs in order
    let mut track_ids = Vec::new();
    if let Some(items_data) = api_resp.get("data")
        .and_then(|v| v.get("relationships"))
        .and_then(|v| v.get("items"))
        .and_then(|v| v.get("data"))
        .and_then(|v| v.as_array())
    {
        for item_ref in items_data {
            if let Some(track_id) = item_ref.get("id").and_then(|v| v.as_str()) {
                track_ids.push(track_id.to_string());
            }
        }
    }

    // Build tracks in order
    let mut tracks = Vec::new();
    for track_id in track_ids {
        if let Some(track_obj) = track_map.get(&track_id) {
            if let Some(attrs) = track_obj.get("attributes").and_then(|v| v.as_object()) {
                if let Some(title) = attrs.get("title").and_then(|v| v.as_str()) {
                    if let Ok(id) = track_id.parse::<u64>() {
                        let duration = parse_iso_duration(
                            attrs.get("duration")
                                .and_then(|v| v.as_str())
                                .unwrap_or("PT0S")
                        );

                        let artist_name = extract_artist_from_track(track_obj, &artist_map);
                        let artists = extract_all_artists_from_track(track_obj, &artist_map);

                        let track_audio_quality = attrs.get("audioQuality")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());

                        let track_media_metadata = attrs.get("mediaTags").and_then(|v| v.as_array()).map(|arr| {
                            let tags = arr.iter()
                                .filter_map(|v| v.as_str())
                                .map(|s| s.to_string())
                                .collect();
                            MediaMetadata { tags }
                        });

                        tracks.push(Track {
                            id,
                            title: title.to_string(),
                            duration,
                            artist: Some(ArtistRef {
                                name: artist_name,
                            }),
                            artists,
                            album: Album {
                                id: album_id,
                                title: title.to_string(),
                                number_of_tracks: None,
                                release_date: None,
                                cover: None,
                                artist: None,
                                audio_quality: None,
                                media_metadata: None,
                                added_at: None,
                            },
                            audio_quality: track_audio_quality,
                            media_metadata: track_media_metadata,
                            added_at: None,
                        });
                    }
                }
            }
        }
    }

    // Extract cover art
    let cover = api_resp.get("data")
        .and_then(|v| v.get("relationships"))
        .and_then(|v| v.get("coverArt"))
        .and_then(|v| v.get("data"))
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|v| v.get("id"))
        .and_then(|v| v.as_str())
        .and_then(|artwork_id| artwork_map.get(artwork_id))
        .and_then(|artwork| artwork.get("attributes"))
        .and_then(|v| v.get("files"))
        .and_then(|v| v.as_array())
        .and_then(|files| {
            files.iter().find(|f| {
                f.get("meta")
                    .and_then(|m| m.get("width"))
                    .and_then(|w| w.as_u64())
                    == Some(320)
            })
        })
        .and_then(|file| file.get("href"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let album = Album {
        id: album_id,
        title,
        number_of_tracks,
        release_date,
        cover,
        artist: None,
        audio_quality,
        media_metadata,
        added_at: None,
    };

    tracing::debug!("Parsed v2 album: {} with {} tracks", album.title, tracks.len());

    Ok((album, tracks, None))
}

fn parse_v2_playlists(api_resp: &serde_json::Value) -> Result<(Vec<Playlist>, u32, Option<String>)> {
    // Get playlist IDs and addedAt timestamps
    let mut playlist_ids_with_dates: Vec<(String, Option<String>)> = Vec::new();

    if let Some(items_data) = api_resp.get("data")
        .and_then(|v| v.get("relationships"))
        .and_then(|v| v.get("items"))
        .and_then(|v| v.get("data"))
        .and_then(|v| v.as_array())
    {
        for item_ref in items_data {
            if let Some(playlist_id) = item_ref.get("id").and_then(|v| v.as_str()) {
                let added_at = item_ref.get("meta")
                    .and_then(|v| v.get("addedAt"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                playlist_ids_with_dates.push((playlist_id.to_string(), added_at));
            }
        }
    }

    // Build a map of playlist IDs to playlist objects from the included array
    let mut playlist_map = HashMap::new();
    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            if item.get("type").and_then(|v| v.as_str()) == Some("playlists") {
                if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                    playlist_map.insert(id.to_string(), item.clone());
                }
            }
        }
    }

    let mut playlists = Vec::new();
    let mut filtered_mix_count = 0u32;
    for (playlist_id, added_at) in playlist_ids_with_dates {
        if let Some(playlist_obj) = playlist_map.get(&playlist_id) {
            if let Some(attrs) = playlist_obj.get("attributes").and_then(|v| v.as_object()) {
                if let Some(name) = attrs.get("name").and_then(|v| v.as_str()) {
                    // Filter out MIX playlists
                    let playlist_type = attrs.get("playlistType").and_then(|v| v.as_str());
                    if playlist_type == Some("MIX") {
                        filtered_mix_count += 1;
                        continue;
                    }

                    let number_of_tracks = attrs.get("numberOfItems")
                        .and_then(|v| v.as_u64())
                        .map(|n| n as u32);

                    let description = attrs.get("description")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());

                    playlists.push(Playlist {
                        uuid: playlist_id,
                        title: name.to_string(),
                        number_of_tracks,
                        description,
                        added_at,
                    });
                }
            }
        }
    }

    let mut total = api_resp.get("data")
        .and_then(|v| v.get("attributes"))
        .and_then(|v| v.get("numberOfItems"))
        .and_then(|v| v.as_u64())
        .unwrap_or(playlists.len() as u64) as u32;

    // Adjust total to exclude MIX playlists that were filtered out
    total = total.saturating_sub(filtered_mix_count);

    let next_link = api_resp.get("data")
        .and_then(|v| v.get("relationships"))
        .and_then(|v| v.get("items"))
        .and_then(|v| v.get("links"))
        .and_then(|v| v.get("next"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    tracing::debug!("Parsed {} playlists, total: {}, has_next: {}", playlists.len(), total, next_link.is_some());

    Ok((playlists, total, next_link))
}

fn parse_v2_playlist_details(api_resp: &serde_json::Value) -> Result<(Playlist, Vec<Track>, Option<String>)> {
    // Extract playlist attributes (may be missing on pagination responses)
    let playlist_attrs_opt = api_resp.get("data")
        .and_then(|v| v.get("attributes"))
        .and_then(|v| v.as_object());

    let playlist_id = api_resp.get("data")
        .and_then(|v| v.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let title = playlist_attrs_opt.and_then(|attrs| attrs.get("name")
        .and_then(|v| v.as_str()))
        .unwrap_or("Unknown")
        .to_string();

    let number_of_tracks = playlist_attrs_opt.and_then(|attrs| attrs.get("numberOfItems")
        .and_then(|v| v.as_u64()))
        .map(|n| n as u32);

    let description = playlist_attrs_opt.and_then(|attrs| attrs.get("description")
        .and_then(|v| v.as_str()))
        .map(|s| s.to_string());

    // Build maps from included array
    let mut track_map = HashMap::new();
    let mut album_map = HashMap::new();
    let mut artwork_map = HashMap::new();
    let artist_map = build_artist_map(api_resp);

    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            let item_type = item.get("type").and_then(|v| v.as_str());
            if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                match item_type {
                    Some("tracks") => {
                        track_map.insert(id.to_string(), item.clone());
                    }
                    Some("albums") => {
                        album_map.insert(id.to_string(), item.clone());
                    }
                    Some("artworks") => {
                        artwork_map.insert(id.to_string(), item.clone());
                    }
                    _ => {}
                }
            }
        }
    }

    // Extract track IDs in order
    // Try initial response structure first (data.relationships.items.data)
    // Then fallback to pagination response structure (data array directly)
    let mut track_ids = Vec::new();
    let items_data = api_resp.get("data")
        .and_then(|v| v.get("relationships"))
        .and_then(|v| v.get("items"))
        .and_then(|v| v.get("data"))
        .and_then(|v| v.as_array())
        .or_else(|| {
            // Pagination response: tracks are directly in data array
            api_resp.get("data").and_then(|v| v.as_array())
        });

    if let Some(items) = items_data {
        for item_ref in items {
            if let Some(track_id) = item_ref.get("id").and_then(|v| v.as_str()) {
                track_ids.push(track_id.to_string());
            }
        }
    }

    // Build tracks in order
    let mut tracks = Vec::new();
    for track_id in track_ids {
        if let Some(track_obj) = track_map.get(&track_id) {
            if let Some(attrs) = track_obj.get("attributes").and_then(|v| v.as_object()) {
                if let Some(track_title) = attrs.get("title").and_then(|v| v.as_str()) {
                    if let Ok(id) = track_id.parse::<u64>() {
                        let duration = parse_iso_duration(
                            attrs.get("duration")
                                .and_then(|v| v.as_str())
                                .unwrap_or("PT0S")
                        );

                        let artist_name = extract_artist_from_track(track_obj, &artist_map);
                        let artists = extract_all_artists_from_track(track_obj, &artist_map);

                        let audio_quality = attrs.get("audioQuality")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());

                        let media_metadata = attrs.get("mediaTags").and_then(|v| v.as_array()).map(|arr| {
                            let tags = arr.iter()
                                .filter_map(|v| v.as_str())
                                .map(|s| s.to_string())
                                .collect();
                            MediaMetadata { tags }
                        });

                        // Extract album from relationships
                        let album_id_str = track_obj.get("relationships")
                            .and_then(|v| v.get("albums"))
                            .and_then(|v| v.get("data"))
                            .and_then(|v| v.as_array())
                            .and_then(|arr| arr.first())
                            .and_then(|v| v.get("id"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("0");

                        let album_obj = track_obj.get("relationships")
                            .and_then(|v| v.get("albums"))
                            .and_then(|v| v.get("data"))
                            .and_then(|v| v.as_array())
                            .and_then(|arr| arr.first())
                            .and_then(|v| v.get("id"))
                            .and_then(|v| v.as_str())
                            .and_then(|album_id| album_map.get(album_id));

                        let (album_title, album_cover) = if let Some(album) = album_obj {
                            let title = album.get("attributes")
                                .and_then(|v| v.get("title"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("Unknown");

                            // Extract artwork URL from album relationships
                            let cover = album.get("relationships")
                                .and_then(|v| v.get("coverArt"))
                                .and_then(|v| v.get("data"))
                                .and_then(|v| v.as_array())
                                .and_then(|arr| arr.first())
                                .and_then(|v| v.get("id"))
                                .and_then(|v| v.as_str())
                                .and_then(|artwork_id| artwork_map.get(artwork_id))
                                .and_then(|artwork| artwork.get("attributes"))
                                .and_then(|v| v.get("files"))
                                .and_then(|v| v.as_array())
                                .and_then(|files| {
                                    files.iter().find(|f| {
                                        f.get("meta")
                                            .and_then(|m| m.get("width"))
                                            .and_then(|w| w.as_u64())
                                            == Some(320)
                                    })
                                })
                                .and_then(|file| file.get("href"))
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string());
                            (title, cover)
                        } else {
                            ("Unknown", None)
                        };

                        let album_id: u64 = album_id_str.parse().unwrap_or(0);

                        tracks.push(Track {
                            id,
                            title: track_title.to_string(),
                            duration,
                            artist: Some(ArtistRef {
                                name: artist_name,
                            }),
                            artists,
                            album: Album {
                                id: album_id,
                                title: album_title.to_string(),
                                number_of_tracks: None,
                                release_date: None,
                                cover: album_cover,
                                artist: None,
                                audio_quality: None,
                                media_metadata: None,
                                added_at: None,
                            },
                            audio_quality,
                            media_metadata,
                            added_at: None,
                        });
                    }
                }
            }
        }
    }

    // Extract next_link - also try different locations for pagination responses
    let next_link = api_resp.get("data")
        .and_then(|v| v.get("relationships"))
        .and_then(|v| v.get("items"))
        .and_then(|v| v.get("links"))
        .and_then(|v| v.get("next"))
        .and_then(|v| v.as_str())
        .or_else(|| {
            // Pagination response: links might be at top level
            api_resp.get("links")
                .and_then(|v| v.get("next"))
                .and_then(|v| v.as_str())
        })
        .map(|s| s.to_string());

    let playlist = Playlist {
        uuid: playlist_id,
        title,
        number_of_tracks,
        description,
        added_at: None,
    };

    tracing::debug!("Parsed v2 playlist: {} with {} tracks, has_next_link: {}", playlist.title, tracks.len(), next_link.is_some());

    Ok((playlist, tracks, next_link))
}

fn parse_v2_playlist_cover_art(api_resp: &serde_json::Value) -> Result<Option<String>> {
    // Extract artwork URL from the included array
    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            if item.get("type").and_then(|v| v.as_str()) == Some("artworks") {
                if let Some(files) = item.get("attributes")
                    .and_then(|v| v.get("files"))
                    .and_then(|v| v.as_array())
                {
                    // Find 320x320 image
                    if let Some(file) = files.iter().find(|f| {
                        f.get("meta")
                            .and_then(|m| m.get("width"))
                            .and_then(|w| w.as_u64())
                            == Some(320)
                    }) {
                        if let Some(href) = file.get("href").and_then(|v| v.as_str()) {
                            return Ok(Some(href.to_string()));
                        }
                    }
                }
            }
        }
    }
    Ok(None)
}

fn parse_v2_search_artists_only(api_resp: &serde_json::Value) -> Result<Vec<Artist>> {
    let artist_map = build_artist_map(api_resp);
    let mut artists = Vec::new();

    if let Some(artist_data) = api_resp.get("data").and_then(|v| v.as_array()) {
        for artist_ref in artist_data {
            if let Some(artist_id) = artist_ref.get("id").and_then(|v| v.as_str()) {
                if let Some(artist_obj) = artist_map.get(artist_id) {
                    if let Some(attrs) = artist_obj.get("attributes") {
                        if let Ok(id_num) = artist_id.parse::<u64>() {
                            let artist = Artist {
                                id: id_num,
                                name: attrs.get("name").and_then(|v| v.as_str()).unwrap_or("Unknown").to_string(),
                                picture: None,
                                added_at: None,
                            };
                            artists.push(artist);
                        }
                    }
                }
            }
        }
    }
    Ok(artists)
}

fn parse_v2_search_tracks_only(api_resp: &serde_json::Value) -> Result<Vec<Track>> {
    let artist_map = build_artist_map(api_resp);
    let mut album_map = HashMap::new();
    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            if item.get("type").and_then(|v| v.as_str()) == Some("albums") {
                if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                    album_map.insert(id.to_string(), item.clone());
                }
            }
        }
    }

    let mut tracks = Vec::new();
    if let Some(track_data) = api_resp.get("data").and_then(|v| v.as_array()) {
        for track_ref in track_data {
            if let Some(track_id) = track_ref.get("id").and_then(|v| v.as_str()) {
                if let Some(attrs) = track_ref.get("attributes") {
                    let title = attrs.get("title").and_then(|v| v.as_str()).unwrap_or("Unknown");
                    let duration_str = attrs.get("duration").and_then(|v| v.as_str()).unwrap_or("PT0S");
                    let duration = parse_iso_duration(duration_str);

                    let album_id = track_ref.get("relationships")
                        .and_then(|r| r.get("album"))
                        .and_then(|a| a.get("data"))
                        .and_then(|d| d.get("id"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("0");

                    let album = if let Some(album_obj) = album_map.get(album_id) {
                        if let Some(album_attrs) = album_obj.get("attributes") {
                            Album {
                                id: album_id.parse().unwrap_or(0),
                                title: album_attrs.get("title").and_then(|v| v.as_str()).unwrap_or("Unknown").to_string(),
                                number_of_tracks: None,
                                release_date: album_attrs.get("releaseDate").and_then(|v| v.as_str()).map(|s| s.to_string()),
                                cover: None,
                                artist: None,
                                audio_quality: None,
                                media_metadata: None,
                                added_at: None,
                            }
                        } else {
                            Album {
                                id: album_id.parse().unwrap_or(0),
                                title: "Unknown".to_string(),
                                number_of_tracks: None,
                                release_date: None,
                                cover: None,
                                artist: None,
                                audio_quality: None,
                                media_metadata: None,
                                added_at: None,
                            }
                        }
                    } else {
                        Album {
                            id: album_id.parse().unwrap_or(0),
                            title: "Unknown".to_string(),
                            number_of_tracks: None,
                            release_date: None,
                            cover: None,
                            artist: None,
                            audio_quality: None,
                            media_metadata: None,
                            added_at: None,
                        }
                    };

                    let artists = extract_all_artists_from_track(track_ref, &artist_map);
                    let track = Track {
                        id: track_id.parse().unwrap_or(0),
                        title: title.to_string(),
                        duration,
                        artist: artists.first().map(|a| a.clone()),
                        artists,
                        album,
                        audio_quality: None,
                        media_metadata: None,
                        added_at: None,
                    };
                    tracks.push(track);
                }
            }
        }
    }
    Ok(tracks)
}

fn parse_v2_search_playlists_only(api_resp: &serde_json::Value) -> Result<Vec<Playlist>> {
    let mut playlists = Vec::new();
    if let Some(playlist_data) = api_resp.get("data").and_then(|v| v.as_array()) {
        for playlist_ref in playlist_data {
            if let Some(playlist_id) = playlist_ref.get("id").and_then(|v| v.as_str()) {
                if let Some(attrs) = playlist_ref.get("attributes") {
                    let title = attrs.get("title")
                        .or_else(|| attrs.get("name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("Unknown");
                    let num_tracks = attrs.get("numberOfTracks")
                        .or_else(|| attrs.get("numberOfItems"))
                        .and_then(|v| v.as_u64())
                        .map(|n| n as u32);

                    let playlist = Playlist {
                        uuid: playlist_id.to_string(),
                        title: title.to_string(),
                        number_of_tracks: num_tracks,
                        description: attrs.get("description").and_then(|v| v.as_str()).map(|s| s.to_string()),
                        added_at: None,
                    };
                    playlists.push(playlist);
                }
            }
        }
    }
    Ok(playlists)
}

fn parse_v2_search(api_resp: &serde_json::Value) -> Result<SearchResponse> {
    let artist_map = build_artist_map(api_resp);
    tracing::debug!("Built artist_map with {} artists", artist_map.len());
    let mut album_map = HashMap::new();
    if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
        for item in included {
            if item.get("type").and_then(|v| v.as_str()) == Some("albums") {
                if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                    album_map.insert(id.to_string(), item.clone());
                }
            }
        }
    }

    let mut search_response = SearchResponse {
        artists: None,
        tracks: None,
        playlists: None,
        artists_cursor: None,
        tracks_cursor: None,
        playlists_cursor: None,
    };

    // Extract artist IDs from relationships
    let mut artists_items = Vec::new();
    if let Some(artist_refs) = api_resp.get("data")
        .and_then(|d| d.get("relationships"))
        .and_then(|r| r.get("artists"))
        .and_then(|a| a.get("data"))
        .and_then(|v| v.as_array())
    {
        if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
            for artist_ref in artist_refs {
                if let Some(artist_id) = artist_ref.get("id").and_then(|v| v.as_str()) {
                    if let Some(artist_obj) = included.iter().find(|item| {
                        item.get("type").and_then(|v| v.as_str()) == Some("artists")
                            && item.get("id").and_then(|v| v.as_str()) == Some(artist_id)
                    }) {
                        if let Some(attrs) = artist_obj.get("attributes") {
                            if let Ok(artist_id_num) = artist_id.parse::<u64>() {
                                let artist = Artist {
                                    id: artist_id_num,
                                    name: attrs.get("name").and_then(|v| v.as_str()).unwrap_or("Unknown").to_string(),
                                    picture: None,
                                    added_at: None,
                                };
                                artists_items.push(artist);
                            }
                        }
                    }
                }
            }
        }
    }

    // Extract track IDs from relationships
    let mut tracks_items = Vec::new();
    tracing::debug!("Looking for track references in relationships...");
    if let Some(track_refs) = api_resp.get("data")
        .and_then(|d| d.get("relationships"))
        .and_then(|r| r.get("tracks"))
        .and_then(|a| a.get("data"))
        .and_then(|v| v.as_array())
    {
        tracing::debug!("Found {} track references", track_refs.len());
        if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
            tracing::debug!("Included array has {} items", included.len());
            for track_ref in track_refs {
                if let Some(track_id) = track_ref.get("id").and_then(|v| v.as_str()) {
                    // Check if track_ref itself is a full object (has attributes from bulk fetch)
                    let track_obj = if track_ref.get("attributes").is_some() {
                        Some(track_ref)
                    } else {
                        // Otherwise look in included array
                        included.iter().find(|item| {
                            item.get("type").and_then(|v| v.as_str()) == Some("tracks")
                                && item.get("id").and_then(|v| v.as_str()) == Some(track_id)
                        })
                    };

                    if let Some(track_obj) = track_obj {
                        if let Some(attrs) = track_obj.get("attributes") {
                            let title = attrs.get("title").and_then(|v| v.as_str()).unwrap_or("Unknown");
                            let duration_str = attrs.get("duration").and_then(|v| v.as_str()).unwrap_or("PT0S");
                            let duration = parse_iso_duration(duration_str);

                            let album_id = track_obj.get("relationships")
                                .and_then(|r| r.get("album"))
                                .and_then(|a| a.get("data"))
                                .and_then(|d| d.get("id"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("0");

                            let album = if let Some(album_obj) = album_map.get(album_id) {
                                if let Some(album_attrs) = album_obj.get("attributes") {
                                    Album {
                                        id: album_id.parse().unwrap_or(0),
                                        title: album_attrs.get("title").and_then(|v| v.as_str()).unwrap_or("Unknown").to_string(),
                                        number_of_tracks: None,
                                        release_date: album_attrs.get("releaseDate").and_then(|v| v.as_str()).map(|s| s.to_string()),
                                        cover: None,
                                        artist: None,
                                        audio_quality: None,
                                        media_metadata: None,
                                        added_at: None,
                                    }
                                } else {
                                    Album {
                                        id: album_id.parse().unwrap_or(0),
                                        title: "Unknown".to_string(),
                                        number_of_tracks: None,
                                        release_date: None,
                                        cover: None,
                                        artist: None,
                                        audio_quality: None,
                                        media_metadata: None,
                                        added_at: None,
                                    }
                                }
                            } else {
                                Album {
                                    id: album_id.parse().unwrap_or(0),
                                    title: "Unknown".to_string(),
                                    number_of_tracks: None,
                                    release_date: None,
                                    cover: None,
                                    artist: None,
                                    audio_quality: None,
                                    media_metadata: None,
                                    added_at: None,
                                }
                            };

                            let track_artists = extract_all_artists_from_track(track_obj, &artist_map);
                            tracing::debug!("Track '{}' has {} artists", title, track_artists.len());

                            if let Ok(track_id_num) = track_id.parse::<u64>() {
                                let track = Track {
                                    id: track_id_num,
                                    title: title.to_string(),
                                    duration,
                                    artist: track_artists.first().cloned(),
                                    artists: track_artists,
                                    album,
                                    audio_quality: attrs.get("audioQuality").and_then(|v| v.as_str()).map(|s| s.to_string()),
                                    media_metadata: None,
                                    added_at: None,
                                };
                                tracks_items.push(track);
                            }
                        }
                    }
                }
            }
        }
    } else {
        tracing::debug!("No track references found in relationships");
    }
    tracing::debug!("Parsed {} tracks total", tracks_items.len());

    // Extract playlist IDs from relationships
    let mut playlists_items = Vec::new();
    tracing::debug!("Looking for playlist references in relationships...");
    if let Some(playlist_refs) = api_resp.get("data")
        .and_then(|d| d.get("relationships"))
        .and_then(|r| r.get("playlists"))
        .and_then(|p| p.get("data"))
        .and_then(|v| v.as_array())
    {
        tracing::debug!("Found {} playlist references", playlist_refs.len());
        if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
            for playlist_ref in playlist_refs {
                if let Some(playlist_id) = playlist_ref.get("id").and_then(|v| v.as_str()) {
                    // Check if playlist_ref itself is a full object (has attributes from bulk fetch)
                    let playlist_obj = if playlist_ref.get("attributes").is_some() {
                        Some(playlist_ref)
                    } else {
                        // Otherwise look in included array
                        included.iter().find(|item| {
                            item.get("type").and_then(|v| v.as_str()) == Some("playlists")
                                && item.get("id").and_then(|v| v.as_str()) == Some(playlist_id)
                        })
                    };

                    if let Some(playlist_obj) = playlist_obj {
                        if let Some(attrs) = playlist_obj.get("attributes") {
                            let playlist = Playlist {
                                uuid: playlist_id.to_string(),
                                title: attrs.get("name").and_then(|v| v.as_str())
                                    .or_else(|| attrs.get("title").and_then(|v| v.as_str()))
                                    .unwrap_or("Unknown").to_string(),
                                number_of_tracks: attrs.get("numberOfItems").and_then(|v| v.as_u64())
                                    .or_else(|| attrs.get("numberOfTracks").and_then(|v| v.as_u64()))
                                    .map(|n| n as u32),
                                description: attrs.get("description").and_then(|v| v.as_str()).map(|s| s.to_string()),
                                added_at: None,
                            };
                            playlists_items.push(playlist);
                        }
                    }
                }
            }
        }
    } else {
        tracing::debug!("No playlist references found in relationships");
    }
    tracing::debug!("Parsed {} playlists total", playlists_items.len());

    if !artists_items.is_empty() {
        search_response.artists = Some(Page {
            total: artists_items.len() as u32,
            items: artists_items,
        });
    }
    if !tracks_items.is_empty() {
        search_response.tracks = Some(Page {
            total: tracks_items.len() as u32,
            items: tracks_items,
        });
    }
    if !playlists_items.is_empty() {
        search_response.playlists = Some(Page {
            total: playlists_items.len() as u32,
            items: playlists_items,
        });
    }

    Ok(search_response)
}

pub struct ApiClient {
    http: reqwest::Client,
    token: RwLock<String>,
    config: Config,
}

impl ApiClient {
    pub fn new(config: Config) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .build()
            .expect("failed to build HTTP client");
        let token = config.access_token.clone().unwrap_or_default();
        Self {
            http,
            token: RwLock::new(token),
            config,
        }
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, params: &[(&str, String)]) -> Result<T> {
        let token = self.token.read().await.clone();
        let url = format!("{BASE}{path}");

        // Build base params that Tidal requires on every request
        let mut all_params: Vec<(&str, String)> = vec![
            ("countryCode", self.config.country_code.clone()),
        ];
        if let Some(sid) = &self.config.session_id {
            all_params.push(("sessionId", sid.clone()));
        }
        all_params.extend_from_slice(params);

        tracing::debug!("API request: GET {}", path);

        let resp = self
            .http
            .get(&url)
            .bearer_auth(&token)
            .header("x-tidal-client-version", CLIENT_VERSION)
            .query(&all_params)
            .send()
            .await
            .context("HTTP request failed")?;

        let status = resp.status();
        tracing::debug!("API response: {} {}", status.as_u16(), path);

        if status == reqwest::StatusCode::UNAUTHORIZED {
            tracing::info!("Token expired, refreshing...");
            let new_token = refresh_token_async(&self.config, &self.http).await?;
            let new_access = new_token.access_token.clone();
            *self.token.write().await = new_access.clone();

            return Ok(self
                .http
                .get(&url)
                .bearer_auth(&new_access)
                .header("x-tidal-client-version", CLIENT_VERSION)
                .query(&all_params)
                .send()
                .await?
                .error_for_status()?
                .json::<T>()
                .await?);
        }

        let bytes = resp.error_for_status().map_err(|e| {
            let status = e.status().unwrap_or(reqwest::StatusCode::INTERNAL_SERVER_ERROR);
            tracing::error!("API error {} on {}: {}", status.as_u16(), path, e);
            e
        })?.bytes().await?;
        serde_json::from_slice::<T>(&bytes).map_err(|e| {
            let snippet: String = String::from_utf8_lossy(&bytes).chars().take(300).collect();
            tracing::error!("JSON parse error on {}: {} — body: {}", path, e, snippet);
            anyhow::anyhow!("{e} — body: {snippet}")
        })
    }



    async fn post_openapi_json(&self, path: &str, body: &serde_json::Value) -> Result<()> {
        let token = self.token.read().await.clone();
        let url = format!("{OPENAPI_BASE}{path}");
        self.http
            .post(&url)
            .bearer_auth(&token)
            .query(&[("countryCode", &self.config.country_code)])
            .json(body)
            .send()
            .await
            .context("openapi POST failed")?
            .error_for_status()?;
        Ok(())
    }

    async fn delete_openapi_json(&self, path: &str, body: &serde_json::Value) -> Result<()> {
        let token = self.token.read().await.clone();
        let url = format!("{OPENAPI_BASE}{path}");
        self.http
            .delete(&url)
            .bearer_auth(&token)
            .query(&[("countryCode", &self.config.country_code)])
            .json(body)
            .send()
            .await
            .context("openapi DELETE failed")?
            .error_for_status()?;
        Ok(())
    }

    async fn post_form(&self, path: &str, form: &[(&str, String)]) -> Result<()> {
        let token = self.token.read().await.clone();
        let url = format!("{BASE}{path}");

        let mut all_params: Vec<(&str, String)> = vec![
            ("countryCode", self.config.country_code.clone()),
        ];
        if let Some(sid) = &self.config.session_id {
            all_params.push(("sessionId", sid.clone()));
        }

        self.http
            .post(&url)
            .bearer_auth(&token)
            .header("x-tidal-client-version", CLIENT_VERSION)
            .query(&all_params)
            .form(form)
            .send()
            .await
            .context("HTTP POST failed")?
            .error_for_status()?;
        Ok(())
    }

    fn uid(&self) -> Result<u64> {
        self.config.user_id.context("user_id not set — re-run to re-authenticate")
    }

    // ── Artists ───────────────────────────────────────────────────────────────

    pub async fn get_favorite_artists(&self, next_link: Option<String>) -> Result<(Page<Artist>, Option<String>)> {
        let token = self.token.read().await.clone();

        // For initial load (no next_link), eagerly load multiple pages to get ~100 artists
        // For pagination, just load one page
        let min_items = if next_link.is_none() { 100 } else { 20 };

        let mut all_artists = Vec::new();
        let mut current_next_link = next_link;
        let mut total_count = 0u32;

        loop {
            let (base_url, params) = if let Some(link) = &current_next_link {
                (format!("{OPENAPI_BASE}{}", link), vec![
                    ("include", "items".to_string()),
                ])
            } else {
                (
                    format!("{OPENAPI_BASE}/userCollectionArtists/me"),
                    vec![
                        ("locale", "en-US".to_string()),
                        ("include", "items".to_string()),
                    ]
                )
            };

            let resp = self.http
                .get(&base_url)
                .bearer_auth(&token)
                .header("x-tidal-client-version", CLIENT_VERSION)
                .query(&params)
                .send()
                .await
                .context("HTTP GET failed")?;

            let status = resp.status();
            let body = resp
                .text()
                .await
                .context("Failed to read response body")?;

            if !status.is_success() {
                tracing::error!("API error {} on /userCollectionArtists/me: {}", status, body);
                anyhow::bail!("HTTP {}", status);
            }

            let api_resp: serde_json::Value = serde_json::from_str(&body)?;
            let (artists, next) = parse_v2_favorite_artists(&api_resp)?;

            tracing::debug!("Artists page loaded: {} artists, has_next_link: {}, total_so_far: {}",
                artists.len(), next.is_some(), all_artists.len() + artists.len());

            if all_artists.is_empty() {
                total_count = api_resp.get("data")
                    .and_then(|v| v.get("attributes"))
                    .and_then(|v| v.get("numberOfItems"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(artists.len() as u64) as u32;
                tracing::debug!("Total artists from API: {}", total_count);
            }

            all_artists.extend(artists);
            current_next_link = next;

            // Stop if we've loaded enough or reached the end
            if all_artists.len() >= min_items || current_next_link.is_none() {
                tracing::debug!("Stopping pagination: loaded {} artists, min_items: {}, has_next: {}",
                    all_artists.len(), min_items, current_next_link.is_some());
                break;
            }
        }

        Ok((
            Page {
                items: all_artists,
                total: total_count,
            },
            current_next_link,
        ))
    }

    pub async fn get_artist_top_tracks(&self, artist_id: u64, next_link: Option<String>) -> Result<(Vec<Track>, Option<String>)> {
        let token = self.token.read().await.clone();

        // For initial load, eagerly load multiple pages to get ~100 tracks
        // For pagination, just load one page
        let min_items = if next_link.is_none() { 100 } else { 20 };

        let mut all_tracks = Vec::new();
        let mut current_next_link = next_link;

        loop {
            let (base_url, params) = if let Some(link) = &current_next_link {
                (format!("{OPENAPI_BASE}{}", link), vec![
                    ("include", "tracks".to_string()),
                ])
            } else {
                (
                    format!("{OPENAPI_BASE}/artists/{artist_id}/relationships/tracks"),
                    vec![
                        ("countryCode", "US".to_string()),
                        ("collapseBy", "FINGERPRINT".to_string()),
                        ("include", "tracks".to_string()),
                    ]
                )
            };

            let resp = self.http
                .get(&base_url)
                .bearer_auth(&token)
                .header("x-tidal-client-version", CLIENT_VERSION)
                .query(&params)
                .send()
                .await
                .context("HTTP GET failed")?;

            let status = resp.status();
            let body = resp
                .text()
                .await
                .context("Failed to read response body")?;

            if !status.is_success() {
                tracing::error!("API error {} on /artists/{}/relationships/tracks: {}", status, artist_id, body);
                anyhow::bail!("HTTP {}", status);
            }

            let api_resp: serde_json::Value = serde_json::from_str(&body)?;
            let (tracks, next) = parse_v2_artist_top_tracks(&api_resp)?;

            tracing::debug!("Artist top tracks page loaded: {} tracks, has_next_link: {}, total_so_far: {}",
                tracks.len(), next.is_some(), all_tracks.len() + tracks.len());

            all_tracks.extend(tracks);
            current_next_link = next;

            // Stop if we've loaded enough or reached the end
            if all_tracks.len() >= min_items || current_next_link.is_none() {
                tracing::debug!("Stopping top tracks pagination: loaded {} tracks, min_items: {}, has_next: {}",
                    all_tracks.len(), min_items, current_next_link.is_some());
                break;
            }
        }

        Ok((all_tracks, current_next_link))
    }

    pub async fn get_artist_details(&self, artist_id: u64) -> Result<(Vec<Album>, Vec<Album>, Vec<Album>, Option<String>, Option<String>)> {
        let token = self.token.read().await.clone();
        let url = format!("{OPENAPI_BASE}/artists/{artist_id}");

        let resp = self.http
            .get(&url)
            .bearer_auth(&token)
            .header("x-tidal-client-version", CLIENT_VERSION)
            .query(&[
                ("countryCode", "US"),
                ("include", "albums,profileArt"),
            ])
            .send()
            .await
            .context("HTTP GET failed")?;

        let status = resp.status();
        let body = resp
            .text()
            .await
            .context("Failed to read response body")?;

        if !status.is_success() {
            tracing::error!("API error {} on /artists/{}: {}", status, artist_id, body);
            anyhow::bail!("HTTP {}", status);
        }

        let api_resp: serde_json::Value = serde_json::from_str(&body)?;
        parse_v2_artist_details(&api_resp)
    }

    pub async fn get_artist_bio(&self, artist_id: u64) -> Result<ArtistBioResponse> {
        self.get(&format!("/artists/{artist_id}/bio"), &[]).await
    }

    // ── Playlists ─────────────────────────────────────────────────────────────

    pub async fn save_playlist(&self, uuid: &str) -> Result<()> {
        let body = serde_json::json!({"data": [{"id": uuid, "type": "playlists"}]});
        self.post_openapi_json("/userCollectionPlaylists/me/relationships/items", &body).await
    }

    pub async fn remove_playlist(&self, uuid: &str) -> Result<()> {
        let body = serde_json::json!({"data": [{"id": uuid, "type": "playlists"}]});
        self.delete_openapi_json("/userCollectionPlaylists/me/relationships/items", &body).await
    }

    // ── Favorites ─────────────────────────────────────────────────────────────

    pub async fn get_favorite_albums_v2(&self, next_link: Option<String>) -> Result<(Vec<Album>, u32, Option<String>)> {
        let actual_url = match next_link {
            Some(link) => format!("{}{}", OPENAPI_BASE, link),
            None => {
                let params = [("locale", "en-US"), ("include", "items")];
                let params_str = params.iter()
                    .map(|(k, v)| format!("{}={}", k, v))
                    .collect::<Vec<_>>()
                    .join("&");
                format!("{}/userCollectionAlbums/me?{}", OPENAPI_BASE, params_str)
            }
        };

        let token = self.token.read().await;
        let res = self.http
            .get(&actual_url)
            .header("Authorization", format!("Bearer {}", *token))
            .header("Accept", "application/vnd.api+json")
            .send()
            .await?;

        let status = res.status();
        let body = res.text().await?;

        if !status.is_success() {
            tracing::error!("API error {} on GET {}: {}", status, actual_url, body);
            anyhow::bail!("HTTP {}", status);
        }

        let api_resp: serde_json::Value = serde_json::from_str(&body)?;
        parse_v2_favorite_albums(&api_resp)
    }

    pub async fn add_favorite_album(&self, album_id: u64) -> Result<()> {
        let uid = self.uid()?;
        self.post_form(
            &format!("/users/{uid}/favorites/albums"),
            &[("albumId", album_id.to_string())],
        ).await
    }

    pub async fn remove_favorite_album(&self, album_id: u64) -> Result<()> {
        let uid = self.uid()?;
        self.delete(&format!("/users/{uid}/favorites/albums/{album_id}")).await
    }

    pub async fn get_favorite_tracks(&self, next_link: Option<String>, _limit: u32) -> Result<(Page<FavoriteTrackEntry>, Option<String>)> {
        let token = self.token.read().await.clone();

        // For initial load (no next_link), eagerly load multiple pages to get ~100 tracks
        // For pagination, just load one page
        let min_items = if next_link.is_none() { 100 } else { 20 };

        let mut all_tracks = Vec::new();
        let mut all_entries = Vec::new();
        let mut current_next_link = next_link;
        let mut total_count = 0u32;

        loop {
            let (base_url, params) = if let Some(link) = &current_next_link {
                (format!("{OPENAPI_BASE}{}", link), vec![
                    ("include", "items.artists,items.albums,items.albums.coverArt".to_string()),
                ])
            } else {
                (
                    format!("{OPENAPI_BASE}/userCollectionTracks/me"),
                    vec![
                        ("locale", "en-US".to_string()),
                        ("include", "items.artists,items.albums,items.albums.coverArt".to_string()),
                    ]
                )
            };

            let resp = self.http
                .get(&base_url)
                .bearer_auth(&token)
                .header("x-tidal-client-version", CLIENT_VERSION)
                .query(&params)
                .send()
                .await
                .context("HTTP GET failed")?;

            let status = resp.status();
            let body = resp
                .text()
                .await
                .context("Failed to read response body")?;

            if current_next_link.is_some() {
                tracing::debug!("API request: GET /userCollectionTracks/.../relationships/items (pagination)");
            } else {
                tracing::debug!("API request: GET /userCollectionTracks/me include=items.artists");
            }
            tracing::debug!("API response: {} /userCollectionTracks", status);

            if !status.is_success() {
                tracing::error!("API error {} on /userCollectionTracks: {}", status, body);
                anyhow::bail!("API error {} on /userCollectionTracks", status);
            }

            let api_resp: serde_json::Value = serde_json::from_str(&body)
                .context("Failed to parse JSON response")?;

            let (tracks, total, next_link) = parse_v2_favorite_tracks(&api_resp)?;
            if total_count == 0 {
                total_count = total;
            }

            for track in tracks {
                all_tracks.push(track.clone());
                all_entries.push(FavoriteTrackEntry {
                    created: track.added_at.clone(),
                    item: track,
                });
            }

            tracing::debug!("Parsed {} tracks this page, total so far: {}", all_tracks.len() - (all_tracks.len() - all_entries.len()), all_entries.len());

            // Stop if we have enough tracks or no more pages
            if all_entries.len() >= min_items || next_link.is_none() {
                current_next_link = next_link;
                break;
            }

            // Otherwise fetch the next page
            current_next_link = next_link;
        }

        let track_ids: Vec<u64> = all_tracks.iter().map(|t| t.id).collect();
        tracing::debug!("Loaded {} favorite tracks total, next_link_available={}, track_ids={:?}", all_entries.len(), current_next_link.is_some(), track_ids);

        Ok((Page {
            items: all_entries,
            total: total_count,
        }, current_next_link))
    }

    // ── Search ────────────────────────────────────────────────────────────────

    pub async fn search(&self, query: &str, _limit: u32) -> Result<SearchResponse> {
        let token = self.token.read().await.clone();
        let url = format!("{}/searchResults/{}", OPENAPI_BASE, query);

        // Fetch initial search results to get artists and relationship links for tracks/playlists
        let res = self.http
            .get(&url)
            .header("Authorization", format!("Bearer {}", token))
            .header("Accept", "application/vnd.api+json")
            .query(&[
                ("countryCode", "US"),
                ("deviceType", "DESKTOP"),
                ("systemType", "DESKTOP"),
                ("clientVersion", "2026.0.1"),
                ("include", "artists"),
                ("include", "tracks"),
                ("include", "playlists"),
                ("explicitFilter", "INCLUDE"),
            ])
            .send()
            .await?;

        let status = res.status();
        let body = res.text().await?;

        if !status.is_success() {
            tracing::error!("API error {} on GET /searchResults/{}: {}", status, query, body);
            anyhow::bail!("HTTP {}", status);
        }

        let mut combined_resp: serde_json::Value = serde_json::from_str(&body)?;
        // Collect artist IDs (first 40 items / 2 pages)
        let mut artist_ids = Vec::new();
        let mut artists_cursor: Option<String> = None;
        if let Some(artists_link) = combined_resp.get("data")
            .and_then(|d| d.get("relationships"))
            .and_then(|r| r.get("artists"))
            .and_then(|a| a.get("links"))
            .and_then(|l| l.get("self"))
            .and_then(|v| v.as_str())
        {
            let mut current_link = Some(artists_link.to_string());
            let mut page_count = 0;
            while let Some(link) = current_link {
                let artists_url = format!("{}{}", OPENAPI_BASE, link);
                let artist_res = self.http
                    .get(&artists_url)
                    .header("Authorization", format!("Bearer {}", token))
                    .header("Accept", "application/vnd.api+json")
                    .send()
                    .await?;

                if !artist_res.status().is_success() {
                    tracing::error!("Failed to fetch artist IDs: {}", artist_res.status());
                    break;
                }

                let artist_body = artist_res.text().await?;
                if let Ok(artist_resp) = serde_json::from_str::<serde_json::Value>(&artist_body) {
                    if let Some(artist_data) = artist_resp.get("data").and_then(|v| v.as_array()) {
                        for artist in artist_data {
                            if let Some(id) = artist.get("id").and_then(|v| v.as_str()) {
                                artist_ids.push(id.to_string());
                            }
                        }
                    }

                    page_count += 1;
                    if page_count >= 2 {
                        artists_cursor = artist_resp.get("links")
                            .and_then(|l| l.get("next"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        break;
                    }

                    current_link = artist_resp.get("links")
                        .and_then(|l| l.get("next"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                } else {
                    break;
                }
            }
        }

        // Collect track IDs (first 40 items / 2 pages)
        let mut track_ids = Vec::new();
        let mut tracks_cursor: Option<String> = None;
        if let Some(tracks_link) = combined_resp.get("data")
            .and_then(|d| d.get("relationships"))
            .and_then(|r| r.get("tracks"))
            .and_then(|t| t.get("links"))
            .and_then(|l| l.get("self"))
            .and_then(|v| v.as_str())
        {
            let mut current_link = Some(tracks_link.to_string());
            let mut page_count = 0;
            while let Some(link) = current_link {
                let tracks_url = format!("{}{}", OPENAPI_BASE, link);
                let track_res = self.http
                    .get(&tracks_url)
                    .header("Authorization", format!("Bearer {}", token))
                    .header("Accept", "application/vnd.api+json")
                    .send()
                    .await?;

                if !track_res.status().is_success() {
                    tracing::error!("Failed to fetch track IDs: {}", track_res.status());
                    break;
                }

                let track_body = track_res.text().await?;
                if let Ok(track_resp) = serde_json::from_str::<serde_json::Value>(&track_body) {
                    if let Some(track_data) = track_resp.get("data").and_then(|v| v.as_array()) {
                        for track in track_data {
                            if let Some(id) = track.get("id").and_then(|v| v.as_str()) {
                                track_ids.push(id.to_string());
                            }
                        }
                    }

                    page_count += 1;
                    if page_count >= 2 {
                        tracks_cursor = track_resp.get("links")
                            .and_then(|l| l.get("next"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        break;
                    }

                    current_link = track_resp.get("links")
                        .and_then(|l| l.get("next"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                } else {
                    break;
                }
            }
        }

        // Collect playlist IDs (first 40 items / 2 pages)
        let mut playlist_ids = Vec::new();
        let mut playlists_cursor: Option<String> = None;
        if let Some(playlists_link) = combined_resp.get("data")
            .and_then(|d| d.get("relationships"))
            .and_then(|r| r.get("playlists"))
            .and_then(|p| p.get("links"))
            .and_then(|l| l.get("self"))
            .and_then(|v| v.as_str())
        {
            let mut current_link = Some(playlists_link.to_string());
            let mut page_count = 0;
            while let Some(link) = current_link {
                let playlists_url = format!("{}{}", OPENAPI_BASE, link);
                let playlist_res = self.http
                    .get(&playlists_url)
                    .header("Authorization", format!("Bearer {}", token))
                    .header("Accept", "application/vnd.api+json")
                    .send()
                    .await?;

                if !playlist_res.status().is_success() {
                    tracing::error!("Failed to fetch playlist IDs: {}", playlist_res.status());
                    break;
                }

                let playlist_body = playlist_res.text().await?;
                if let Ok(playlist_resp) = serde_json::from_str::<serde_json::Value>(&playlist_body) {
                    if let Some(playlist_data) = playlist_resp.get("data").and_then(|v| v.as_array()) {
                        for playlist in playlist_data {
                            if let Some(id) = playlist.get("id").and_then(|v| v.as_str()) {
                                playlist_ids.push(id.to_string());
                            }
                        }
                    }

                    page_count += 1;
                    if page_count >= 2 {
                        playlists_cursor = playlist_resp.get("links")
                            .and_then(|l| l.get("next"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        break;
                    }

                    current_link = playlist_resp.get("links")
                        .and_then(|l| l.get("next"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                } else {
                    break;
                }
            }
        }

        // Bulk fetch all artists (batched in chunks of 20)
        for chunk in artist_ids.chunks(20) {
            let mut query_params = vec![("countryCode", "US".to_string())];
            for id in chunk {
                query_params.push(("filter[id]", id.clone()));
            }

            let artists_url = format!("{}/artists", OPENAPI_BASE);
            let artist_res = self.http
                .get(&artists_url)
                .header("Authorization", format!("Bearer {}", token))
                .header("Accept", "application/vnd.api+json")
                .query(&query_params)
                .send()
                .await?;

            let status = artist_res.status();
            let body = artist_res.text().await?;
            if status.is_success() {
                if let Ok(artist_resp) = serde_json::from_str::<serde_json::Value>(&body) {
                    // Merge artist data
                    if let Some(artist_data) = artist_resp.get("data").and_then(|v| v.as_array()) {
                        if let Some(main_data) = combined_resp.get_mut("data") {
                            if let Some(relationships) = main_data.get_mut("relationships") {
                                if let Some(artists_obj) = relationships.get_mut("artists") {
                                    if let Some(data_array) = artists_obj.get_mut("data") {
                                        if let serde_json::Value::Array(arr) = data_array {
                                            for item in artist_data {
                                                arr.push(item.clone());
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if let Some(included) = artist_resp.get("included").and_then(|v| v.as_array()) {
                        if let Some(combined_included) = combined_resp.get_mut("included") {
                            if let serde_json::Value::Array(arr) = combined_included {
                                for item in included {
                                    arr.push(item.clone());
                                }
                            }
                        } else {
                            combined_resp["included"] = serde_json::Value::Array(included.clone());
                        }
                    }
                }
            } else {
                tracing::error!("Artist bulk fetch error ({}): {}", status, body);
            }
        }

        // Bulk fetch all tracks with artist data (batched in chunks of 20)
        for chunk in track_ids.chunks(20) {
            let mut query_params = vec![("countryCode", "US".to_string()), ("include", "artists".to_string())];
            for id in chunk {
                query_params.push(("filter[id]", id.clone()));
            }

            let tracks_url = format!("{}/tracks", OPENAPI_BASE);
            let track_res = self.http
                .get(&tracks_url)
                .header("Authorization", format!("Bearer {}", token))
                .header("Accept", "application/vnd.api+json")
                .query(&query_params)
                .send()
                .await?;

            let status = track_res.status();
            let body = track_res.text().await?;
            if status.is_success() {
                if let Ok(track_resp) = serde_json::from_str::<serde_json::Value>(&body) {
                    // Merge track data and included artists
                    if let Some(track_data) = track_resp.get("data").and_then(|v| v.as_array()) {
                        if let Some(main_data) = combined_resp.get_mut("data") {
                            if let Some(relationships) = main_data.get_mut("relationships") {
                                if let Some(tracks_obj) = relationships.get_mut("tracks") {
                                    if let Some(data_array) = tracks_obj.get_mut("data") {
                                        if let serde_json::Value::Array(arr) = data_array {
                                            for item in track_data {
                                                arr.push(item.clone());
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if let Some(included) = track_resp.get("included").and_then(|v| v.as_array()) {
                        if let Some(combined_included) = combined_resp.get_mut("included") {
                            if let serde_json::Value::Array(arr) = combined_included {
                                for item in included {
                                    arr.push(item.clone());
                                }
                            }
                        } else {
                            combined_resp["included"] = serde_json::Value::Array(included.clone());
                        }
                    }
                }
            } else {
                tracing::error!("Track bulk fetch error ({}): {}", status, body);
            }
        }

        // Bulk fetch all playlists (batched in chunks of 20)
        for chunk in playlist_ids.chunks(20) {
            let mut query_params = vec![("countryCode", "US".to_string())];
            for id in chunk {
                query_params.push(("filter[id]", id.clone()));
            }

            let playlists_url = format!("{}/playlists", OPENAPI_BASE);
            let playlist_res = self.http
                .get(&playlists_url)
                .header("Authorization", format!("Bearer {}", token))
                .header("Accept", "application/vnd.api+json")
                .query(&query_params)
                .send()
                .await?;

            let status = playlist_res.status();
            let body = playlist_res.text().await?;
            if status.is_success() {
                if let Ok(playlist_resp) = serde_json::from_str::<serde_json::Value>(&body) {
                    // Merge playlist data
                    if let Some(playlist_data) = playlist_resp.get("data").and_then(|v| v.as_array()) {
                        if let Some(main_data) = combined_resp.get_mut("data") {
                            if let Some(relationships) = main_data.get_mut("relationships") {
                                if let Some(playlists_obj) = relationships.get_mut("playlists") {
                                    if let Some(data_array) = playlists_obj.get_mut("data") {
                                        if let serde_json::Value::Array(arr) = data_array {
                                            for item in playlist_data {
                                                arr.push(item.clone());
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if let Some(included) = playlist_resp.get("included").and_then(|v| v.as_array()) {
                        if let Some(combined_included) = combined_resp.get_mut("included") {
                            if let serde_json::Value::Array(arr) = combined_included {
                                for item in included {
                                    arr.push(item.clone());
                                }
                            }
                        } else {
                            combined_resp["included"] = serde_json::Value::Array(included.clone());
                        }
                    }
                }
            } else {
                tracing::error!("Playlist bulk fetch error ({}): {}", status, body);
            }
        }

        let mut response = parse_v2_search(&combined_resp)?;
        response.artists_cursor = artists_cursor;
        response.tracks_cursor = tracks_cursor;
        response.playlists_cursor = playlists_cursor;
        Ok(response)
    }

    pub async fn search_more_artists(&self, cursor: &str) -> Result<(Vec<Artist>, Option<String>)> {
        let token = self.token.read().await.clone();
        let url = format!("{}{}", OPENAPI_BASE, cursor);

        let res = self.http
            .get(&url)
            .header("Authorization", format!("Bearer {}", token))
            .header("Accept", "application/vnd.api+json")
            .send()
            .await?;

        let status = res.status();
        let body = res.text().await?;

        if !status.is_success() {
            tracing::error!("API error {} fetching more artists: {}", status, body);
            anyhow::bail!("HTTP {}", status);
        }

        let api_resp: serde_json::Value = serde_json::from_str(&body)?;
        let mut artist_ids = Vec::new();
        let next_cursor;

        if let Some(artist_data) = api_resp.get("data").and_then(|v| v.as_array()) {
            for artist in artist_data {
                if let Some(id) = artist.get("id").and_then(|v| v.as_str()) {
                    artist_ids.push(id.to_string());
                }
            }
        }

        next_cursor = api_resp.get("links")
            .and_then(|l| l.get("next"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        // Bulk fetch artists
        let mut combined_resp = serde_json::Value::Object(serde_json::Map::new());
        combined_resp["data"] = serde_json::Value::Array(vec![]);
        combined_resp["included"] = serde_json::Value::Array(vec![]);

        for chunk in artist_ids.chunks(20) {
            let mut query_params = vec![("countryCode", "US".to_string())];
            for id in chunk {
                query_params.push(("filter[id]", id.clone()));
            }

            let artists_url = format!("{}/artists", OPENAPI_BASE);
            let artist_res = self.http
                .get(&artists_url)
                .header("Authorization", format!("Bearer {}", token))
                .header("Accept", "application/vnd.api+json")
                .query(&query_params)
                .send()
                .await?;

            if artist_res.status().is_success() {
                if let Ok(artist_resp) = serde_json::from_str::<serde_json::Value>(&artist_res.text().await?) {
                    if let Some(data) = artist_resp.get("data").and_then(|v| v.as_array()) {
                        if let Some(arr) = combined_resp.get_mut("data").and_then(|v| v.as_array_mut()) {
                            for item in data {
                                arr.push(item.clone());
                            }
                        }
                    }
                }
            }
        }

        let artists = parse_v2_search_artists_only(&combined_resp)?;
        Ok((artists, next_cursor))
    }

    pub async fn search_more_tracks(&self, cursor: &str) -> Result<(Vec<Track>, Option<String>)> {
        let token = self.token.read().await.clone();
        let url = format!("{}{}", OPENAPI_BASE, cursor);

        let res = self.http
            .get(&url)
            .header("Authorization", format!("Bearer {}", token))
            .header("Accept", "application/vnd.api+json")
            .send()
            .await?;

        let status = res.status();
        let body = res.text().await?;

        if !status.is_success() {
            tracing::error!("API error {} fetching more tracks: {}", status, body);
            anyhow::bail!("HTTP {}", status);
        }

        let api_resp: serde_json::Value = serde_json::from_str(&body)?;
        let mut track_ids = Vec::new();

        if let Some(track_data) = api_resp.get("data").and_then(|v| v.as_array()) {
            for track in track_data {
                if let Some(id) = track.get("id").and_then(|v| v.as_str()) {
                    track_ids.push(id.to_string());
                }
            }
        }

        let next_cursor = api_resp.get("links")
            .and_then(|l| l.get("next"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        // Bulk fetch tracks
        let mut combined_resp = serde_json::Value::Object(serde_json::Map::new());
        combined_resp["data"] = serde_json::Value::Array(vec![]);
        combined_resp["included"] = serde_json::Value::Array(vec![]);

        for chunk in track_ids.chunks(20) {
            let mut query_params = vec![("countryCode", "US".to_string()), ("include", "artists".to_string())];
            for id in chunk {
                query_params.push(("filter[id]", id.clone()));
            }

            let tracks_url = format!("{}/tracks", OPENAPI_BASE);
            let track_res = self.http
                .get(&tracks_url)
                .header("Authorization", format!("Bearer {}", token))
                .header("Accept", "application/vnd.api+json")
                .query(&query_params)
                .send()
                .await?;

            if track_res.status().is_success() {
                if let Ok(track_resp) = serde_json::from_str::<serde_json::Value>(&track_res.text().await?) {
                    if let Some(data) = track_resp.get("data").and_then(|v| v.as_array()) {
                        if let Some(arr) = combined_resp.get_mut("data").and_then(|v| v.as_array_mut()) {
                            for item in data {
                                arr.push(item.clone());
                            }
                        }
                    }
                    if let Some(included) = track_resp.get("included").and_then(|v| v.as_array()) {
                        if let Some(arr) = combined_resp.get_mut("included").and_then(|v| v.as_array_mut()) {
                            for item in included {
                                arr.push(item.clone());
                            }
                        }
                    }
                }
            }
        }

        let tracks = parse_v2_search_tracks_only(&combined_resp)?;
        Ok((tracks, next_cursor))
    }

    pub async fn search_more_playlists(&self, cursor: &str) -> Result<(Vec<Playlist>, Option<String>)> {
        let token = self.token.read().await.clone();
        let url = format!("{}{}", OPENAPI_BASE, cursor);

        let res = self.http
            .get(&url)
            .header("Authorization", format!("Bearer {}", token))
            .header("Accept", "application/vnd.api+json")
            .send()
            .await?;

        let status = res.status();
        let body = res.text().await?;

        if !status.is_success() {
            tracing::error!("API error {} fetching more playlists: {}", status, body);
            anyhow::bail!("HTTP {}", status);
        }

        let api_resp: serde_json::Value = serde_json::from_str(&body)?;
        let mut playlist_ids = Vec::new();

        if let Some(playlist_data) = api_resp.get("data").and_then(|v| v.as_array()) {
            for playlist in playlist_data {
                if let Some(id) = playlist.get("id").and_then(|v| v.as_str()) {
                    playlist_ids.push(id.to_string());
                }
            }
        }

        let next_cursor = api_resp.get("links")
            .and_then(|l| l.get("next"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        // Bulk fetch playlists
        let mut combined_resp = serde_json::Value::Object(serde_json::Map::new());
        combined_resp["data"] = serde_json::Value::Array(vec![]);
        combined_resp["included"] = serde_json::Value::Array(vec![]);

        for chunk in playlist_ids.chunks(20) {
            let mut query_params = vec![("countryCode", "US".to_string())];
            for id in chunk {
                query_params.push(("filter[id]", id.clone()));
            }

            let playlists_url = format!("{}/playlists", OPENAPI_BASE);
            let playlist_res = self.http
                .get(&playlists_url)
                .header("Authorization", format!("Bearer {}", token))
                .header("Accept", "application/vnd.api+json")
                .query(&query_params)
                .send()
                .await?;

            if playlist_res.status().is_success() {
                if let Ok(playlist_resp) = serde_json::from_str::<serde_json::Value>(&playlist_res.text().await?) {
                    if let Some(data) = playlist_resp.get("data").and_then(|v| v.as_array()) {
                        if let Some(arr) = combined_resp.get_mut("data").and_then(|v| v.as_array_mut()) {
                            for item in data {
                                arr.push(item.clone());
                            }
                        }
                    }
                }
            }
        }

        let playlists = parse_v2_search_playlists_only(&combined_resp)?;
        Ok((playlists, next_cursor))
    }

    pub async fn search_artists(&self, query: &str, _limit: u32) -> Result<Vec<Artist>> {
        let token = self.token.read().await;
        let url = format!("{}/searchResults/{}", OPENAPI_BASE, query);

        let res = self.http
            .get(&url)
            .header("Authorization", format!("Bearer {}", *token))
            .header("Accept", "application/vnd.api+json")
            .query(&[
                ("countryCode", "US"),
                ("deviceType", "DESKTOP"),
                ("systemType", "DESKTOP"),
                ("clientVersion", "2026.0.1"),
                ("include", "artists"),
                ("explicitFilter", "INCLUDE"),
            ])
            .send()
            .await?;

        let status = res.status();
        let body = res.text().await?;

        if !status.is_success() {
            tracing::error!("API error {} on GET /searchResults/{}: {}", status, query, body);
            anyhow::bail!("HTTP {}", status);
        }

        let api_resp: serde_json::Value = serde_json::from_str(&body)?;
        let search_response = parse_v2_search(&api_resp)?;
        Ok(search_response.artists.map(|p| p.items).unwrap_or_default())
    }

    // ── Albums ────────────────────────────────────────────────────────────────

    pub async fn get_album_v2(&self, album_id: u64) -> Result<(Album, Vec<Track>, Option<String>)> {
        let url = format!("{}/albums/{}", OPENAPI_BASE, album_id);
        let params = [("countryCode", "US"), ("include", "coverArt,items")];
        let params_str = params.iter()
            .map(|(k, v)| format!("{}={}", k, v))
            .collect::<Vec<_>>()
            .join("&");
        let actual_url = format!("{}?{}", url, params_str);

        let token = self.token.read().await;
        let res = self.http
            .get(&actual_url)
            .header("Authorization", format!("Bearer {}", *token))
            .header("Accept", "application/vnd.api+json")
            .send()
            .await?;

        let status = res.status();
        let body = res.text().await?;

        if !status.is_success() {
            tracing::error!("API error {} on GET {}: {}", status, actual_url, body);
            anyhow::bail!("HTTP {}", status);
        }

        let api_resp: serde_json::Value = serde_json::from_str(&body)?;
        parse_v2_album_details(&api_resp)
    }

    pub async fn get_playlists_v2(&self, next_link: Option<String>) -> Result<(Vec<Playlist>, u32, Option<String>)> {
        let actual_url = match next_link {
            Some(link) => format!("{}{}", OPENAPI_BASE, link),
            None => {
                let params = [("locale", "en-US"), ("include", "items")];
                let params_str = params.iter()
                    .map(|(k, v)| format!("{}={}", k, v))
                    .collect::<Vec<_>>()
                    .join("&");
                format!("{}/userCollectionPlaylists/me?{}", OPENAPI_BASE, params_str)
            }
        };

        let token = self.token.read().await;
        let res = self.http
            .get(&actual_url)
            .header("Authorization", format!("Bearer {}", *token))
            .header("Accept", "application/vnd.api+json")
            .send()
            .await?;

        let status = res.status();
        let body = res.text().await?;

        if !status.is_success() {
            tracing::error!("API error {} on GET {}: {}", status, actual_url, body);
            anyhow::bail!("HTTP {}", status);
        }

        let api_resp: serde_json::Value = serde_json::from_str(&body)?;
        parse_v2_playlists(&api_resp)
    }

    pub async fn get_playlist_v2(&self, uuid: &str, next_link: Option<String>) -> Result<(Playlist, Vec<Track>, Option<String>)> {
        let token = self.token.read().await.clone();
        let is_initial_load = next_link.is_none();

        // For initial load (no next_link), eagerly load multiple pages to get ~100 tracks
        // For pagination, just load one page
        let min_items = if is_initial_load { 100 } else { 20 };

        let mut all_tracks = Vec::new();
        let mut playlist_info: Option<(Playlist, Option<String>)> = None;
        let mut current_next_link = next_link;

        loop {
            let (base_url, params) = if let Some(link) = &current_next_link {
                (format!("{OPENAPI_BASE}{}", link), vec![
                    ("include", "items.artists,items.albums,items.albums.coverArt".to_string()),
                ])
            } else {
                (
                    format!("{OPENAPI_BASE}/playlists/{}", uuid),
                    vec![
                        ("countryCode", "US".to_string()),
                        ("include", "items.artists,items.albums,items.albums.coverArt".to_string()),
                    ]
                )
            };

            let resp = self.http
                .get(&base_url)
                .bearer_auth(&token)
                .header("x-tidal-client-version", CLIENT_VERSION)
                .query(&params)
                .send()
                .await
                .context("HTTP GET failed")?;

            let status = resp.status();
            let body = resp
                .text()
                .await
                .context("Failed to read response body")?;

            if current_next_link.is_some() {
                tracing::debug!("API request: GET /playlists/{}/relationships/items (pagination)", uuid);
            } else {
                tracing::debug!("API request: GET /playlists/{} include=items.artists", uuid);
            }
            tracing::debug!("API response: {} /playlists/{}", status, uuid);

            if !status.is_success() {
                tracing::error!("API error {} on /playlists/{}: {}", status, uuid, body);
                anyhow::bail!("API error {} on /playlists/{}", status, uuid);
            }

            let api_resp: serde_json::Value = serde_json::from_str(&body)
                .context("Failed to parse JSON response")?;

            let (playlist, tracks, next_link) = parse_v2_playlist_details(&api_resp)?;

            if playlist_info.is_none() {
                playlist_info = Some((playlist, None));
            }

            let page_count = tracks.len();
            let has_next = next_link.is_some();

            for track in tracks {
                all_tracks.push(track);
            }

            tracing::debug!("Playlist '{}' eager load: got {} tracks this page, {} total, next_link: {}",
                uuid, page_count, all_tracks.len(), has_next);

            // Stop if we have enough tracks or no more pages
            if all_tracks.len() >= min_items || !has_next {
                current_next_link = next_link;
                tracing::debug!("Playlist '{}' stopping eager load: total={}, min_items={}, has_next_link={}",
                    uuid, all_tracks.len(), min_items, has_next);
                break;
            }

            // Otherwise fetch the next page
            current_next_link = next_link;
        }

        let (mut playlist, _) = playlist_info.unwrap();
        // On pagination responses, the UUID gets lost because pagination responses don't have it
        // Restore the correct UUID from the function parameter so response handler can match it
        playlist.uuid = uuid.to_string();

        tracing::debug!("Returning playlist '{}' (uuid={}) with number_of_tracks={:?}, eager_loaded_tracks={}, next_link={}",
            playlist.title, playlist.uuid, playlist.number_of_tracks, all_tracks.len(), current_next_link.is_some());

        Ok((playlist, all_tracks, current_next_link))
    }

    pub async fn get_playlist_cover_art(&self, uuid: &str) -> Result<Option<String>> {
        let url = format!("{}/playlists/{}/relationships/coverArt", OPENAPI_BASE, uuid);
        let params = [("countryCode", "US"), ("include", "coverArt")];
        let params_str = params.iter()
            .map(|(k, v)| format!("{}={}", k, v))
            .collect::<Vec<_>>()
            .join("&");
        let actual_url = format!("{}?{}", url, params_str);

        let token = self.token.read().await;
        let res = self.http
            .get(&actual_url)
            .header("Authorization", format!("Bearer {}", *token))
            .header("Accept", "application/vnd.api+json")
            .send()
            .await?;

        let status = res.status();
        let body = res.text().await?;

        if !status.is_success() {
            tracing::error!("API error {} on GET {}: {}", status, actual_url, body);
            anyhow::bail!("HTTP {}", status);
        }

        let api_resp: serde_json::Value = serde_json::from_str(&body)?;
        parse_v2_playlist_cover_art(&api_resp)
    }

    // ── Radio ─────────────────────────────────────────────────────────────────

    pub async fn get_track_radio(&self, track_id: u64, _limit: u32) -> Result<Page<Track>> {
        let token = self.token.read().await.clone();
        let url = format!("{}/tracks/{}/relationships/radio", OPENAPI_BASE, track_id);

        let res = self.http
            .get(&url)
            .header("Authorization", format!("Bearer {}", token))
            .header("Accept", "application/vnd.api+json")
            .query(&[
                ("countryCode", "US"),
                ("include", "radio.items.artists,radio.items.albums"),
            ])
            .send()
            .await?;

        let status = res.status();
        let body = res.text().await?;

        if !status.is_success() {
            tracing::error!("API error {} fetching track radio: {}", status, body);
            anyhow::bail!("HTTP {}", status);
        }

        let api_resp: serde_json::Value = serde_json::from_str(&body)?;

        // Extract tracks from the playlist's items relationship
        let mut tracks = Vec::new();
        let artist_map = build_artist_map(&api_resp);
        let mut album_map = HashMap::new();

        if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
            tracing::debug!("Radio: processing {} included items", included.len());
            for item in included {
                if let Some(item_type) = item.get("type").and_then(|v| v.as_str()) {
                    if item_type == "albums" {
                        if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                            tracing::debug!("Radio: found album {}", id);
                            album_map.insert(id.to_string(), item.clone());
                        }
                    }
                }
            }
            tracing::debug!("Radio: album_map has {} entries", album_map.len());
        }

        // Get playlist ID from data array
        let playlist_cover_url: Option<String> = None;
        if let Some(playlist_ref) = api_resp.get("data").and_then(|v| v.as_array()).and_then(|a| a.first()) {
            if let Some(playlist_id) = playlist_ref.get("id").and_then(|v| v.as_str()) {
                // Find the actual playlist object in included array
                if let Some(playlist_obj) = api_resp.get("included").and_then(|v| v.as_array()).and_then(|arr| {
                    arr.iter().find(|item| {
                        item.get("type").and_then(|v| v.as_str()) == Some("playlists")
                            && item.get("id").and_then(|v| v.as_str()) == Some(playlist_id)
                    })
                }) {
                    if let Some(items_rel) = playlist_obj.get("relationships")
                        .and_then(|r| r.get("items"))
                        .and_then(|i| i.get("data"))
                        .and_then(|d| d.as_array())
                    {
                        tracing::debug!("Found {} items in playlist", items_rel.len());
                for track_ref in items_rel {
                    if let Some(track_id_str) = track_ref.get("id").and_then(|v| v.as_str()) {
                        // Find track in included array
                        if let Some(track_obj) = api_resp.get("included").and_then(|v| v.as_array()).and_then(|arr| {
                            arr.iter().find(|item| {
                                item.get("type").and_then(|v| v.as_str()) == Some("tracks")
                                    && item.get("id").and_then(|v| v.as_str()) == Some(track_id_str)
                            })
                        }) {
                            if let Some(attrs) = track_obj.get("attributes") {
                                let title = attrs.get("title").and_then(|v| v.as_str()).unwrap_or("Unknown");
                                let duration_str = attrs.get("duration").and_then(|v| v.as_str()).unwrap_or("PT0S");
                                let duration = parse_iso_duration(duration_str);

                                let album_id = if let Some(rels) = track_obj.get("relationships") {
                                    rels.get("albums")
                                        .and_then(|a| a.get("data"))
                                        .and_then(|d| d.as_array())
                                        .and_then(|arr| arr.first())
                                        .and_then(|item| item.get("id"))
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("0")
                                } else {
                                    "0"
                                };

                                tracing::debug!("Radio: track {} looking for album {}, album_map size: {}", track_id_str, album_id, album_map.len());
                                let album = if let Some(album_obj) = album_map.get(album_id) {
                                    tracing::debug!("Radio: found album object for {}", album_id);
                                    let cover_id = album_obj.get("relationships")
                                        .and_then(|r| r.get("coverArt"))
                                        .and_then(|c| c.get("data"))
                                        .and_then(|d| d.as_array())
                                        .and_then(|arr| arr.first())
                                        .and_then(|c| c.get("id"))
                                        .and_then(|v| v.as_str())
                                        .map(|s| s.to_string());
                                    tracing::debug!("Radio: album {} cover_id: {:?}", album_id, cover_id);

                                    if let Some(album_attrs) = album_obj.get("attributes") {
                                        Album {
                                            id: album_id.parse().unwrap_or(0),
                                            title: album_attrs.get("title").and_then(|v| v.as_str()).unwrap_or("Unknown").to_string(),
                                            number_of_tracks: None,
                                            release_date: album_attrs.get("releaseDate").and_then(|v| v.as_str()).map(|s| s.to_string()),
                                            cover: cover_id,
                                            artist: None,
                                            audio_quality: None,
                                            media_metadata: None,
                                            added_at: None,
                                        }
                                    } else {
                                        Album {
                                            id: album_id.parse().unwrap_or(0),
                                            title: "Unknown".to_string(),
                                            number_of_tracks: None,
                                            release_date: None,
                                            cover: cover_id,
                                            artist: None,
                                            audio_quality: None,
                                            media_metadata: None,
                                            added_at: None,
                                        }
                                    }
                                } else {
                                    Album {
                                        id: album_id.parse().unwrap_or(0),
                                        title: "Unknown".to_string(),
                                        number_of_tracks: None,
                                        release_date: None,
                                        cover: None,
                                        artist: None,
                                        audio_quality: None,
                                        media_metadata: None,
                                        added_at: None,
                                    }
                                };

                                let artists = extract_all_artists_from_track(track_obj, &artist_map);
                                let track = Track {
                                    id: track_id_str.parse().unwrap_or(0),
                                    title: title.to_string(),
                                    duration,
                                    artist: artists.first().map(|a| a.clone()),
                                    artists,
                                    album,
                                    audio_quality: None,
                                    media_metadata: None,
                                    added_at: None,
                                };
                                tracks.push(track);
                            }
                        }
                    }
                }
            }
            }
        }
        }

        Ok(Page {
            total: tracks.len() as u32,
            items: tracks,
        })
    }

    pub async fn get_artist_radio(&self, artist_id: u64, _limit: u32) -> Result<Page<Track>> {
        let token = self.token.read().await.clone();
        let url = format!("{}/artists/{}/relationships/radio", OPENAPI_BASE, artist_id);

        let res = self.http
            .get(&url)
            .header("Authorization", format!("Bearer {}", token))
            .header("Accept", "application/vnd.api+json")
            .query(&[
                ("countryCode", "US"),
                ("include", "radio.items.artists,radio.items.albums"),
            ])
            .send()
            .await?;

        let status = res.status();
        let body = res.text().await?;

        if !status.is_success() {
            tracing::error!("API error {} fetching artist radio: {}", status, body);
            anyhow::bail!("HTTP {}", status);
        }

        let api_resp: serde_json::Value = serde_json::from_str(&body)?;

        // Extract tracks from the playlist's items relationship
        let mut tracks = Vec::new();
        let artist_map = build_artist_map(&api_resp);
        let mut album_map = HashMap::new();

        if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
            tracing::debug!("Radio: processing {} included items", included.len());
            for item in included {
                if let Some(item_type) = item.get("type").and_then(|v| v.as_str()) {
                    if item_type == "albums" {
                        if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                            tracing::debug!("Radio: found album {}", id);
                            album_map.insert(id.to_string(), item.clone());
                        }
                    }
                }
            }
            tracing::debug!("Radio: album_map has {} entries", album_map.len());
        }

        // Get playlist ID from data array
        let playlist_cover_url: Option<String> = None;
        if let Some(playlist_ref) = api_resp.get("data").and_then(|v| v.as_array()).and_then(|a| a.first()) {
            if let Some(playlist_id) = playlist_ref.get("id").and_then(|v| v.as_str()) {
                // Find the actual playlist object in included array
                if let Some(playlist_obj) = api_resp.get("included").and_then(|v| v.as_array()).and_then(|arr| {
                    arr.iter().find(|item| {
                        item.get("type").and_then(|v| v.as_str()) == Some("playlists")
                            && item.get("id").and_then(|v| v.as_str()) == Some(playlist_id)
                    })
                }) {
                    if let Some(items_rel) = playlist_obj.get("relationships")
                        .and_then(|r| r.get("items"))
                        .and_then(|i| i.get("data"))
                        .and_then(|d| d.as_array())
                    {
                        tracing::debug!("Found {} items in playlist", items_rel.len());
                for track_ref in items_rel {
                    if let Some(track_id_str) = track_ref.get("id").and_then(|v| v.as_str()) {
                        // Find track in included array
                        if let Some(track_obj) = api_resp.get("included").and_then(|v| v.as_array()).and_then(|arr| {
                            arr.iter().find(|item| {
                                item.get("type").and_then(|v| v.as_str()) == Some("tracks")
                                    && item.get("id").and_then(|v| v.as_str()) == Some(track_id_str)
                            })
                        }) {
                            if let Some(attrs) = track_obj.get("attributes") {
                                let title = attrs.get("title").and_then(|v| v.as_str()).unwrap_or("Unknown");
                                let duration_str = attrs.get("duration").and_then(|v| v.as_str()).unwrap_or("PT0S");
                                let duration = parse_iso_duration(duration_str);

                                let album_id = if let Some(rels) = track_obj.get("relationships") {
                                    rels.get("albums")
                                        .and_then(|a| a.get("data"))
                                        .and_then(|d| d.as_array())
                                        .and_then(|arr| arr.first())
                                        .and_then(|item| item.get("id"))
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("0")
                                } else {
                                    "0"
                                };

                                tracing::debug!("Radio: track {} looking for album {}, album_map size: {}", track_id_str, album_id, album_map.len());
                                let album = if let Some(album_obj) = album_map.get(album_id) {
                                    tracing::debug!("Radio: found album object for {}", album_id);
                                    let cover_id = album_obj.get("relationships")
                                        .and_then(|r| r.get("coverArt"))
                                        .and_then(|c| c.get("data"))
                                        .and_then(|d| d.as_array())
                                        .and_then(|arr| arr.first())
                                        .and_then(|c| c.get("id"))
                                        .and_then(|v| v.as_str())
                                        .map(|s| s.to_string());
                                    tracing::debug!("Radio: album {} cover_id: {:?}", album_id, cover_id);

                                    if let Some(album_attrs) = album_obj.get("attributes") {
                                        Album {
                                            id: album_id.parse().unwrap_or(0),
                                            title: album_attrs.get("title").and_then(|v| v.as_str()).unwrap_or("Unknown").to_string(),
                                            number_of_tracks: None,
                                            release_date: album_attrs.get("releaseDate").and_then(|v| v.as_str()).map(|s| s.to_string()),
                                            cover: cover_id,
                                            artist: None,
                                            audio_quality: None,
                                            media_metadata: None,
                                            added_at: None,
                                        }
                                    } else {
                                        Album {
                                            id: album_id.parse().unwrap_or(0),
                                            title: "Unknown".to_string(),
                                            number_of_tracks: None,
                                            release_date: None,
                                            cover: cover_id,
                                            artist: None,
                                            audio_quality: None,
                                            media_metadata: None,
                                            added_at: None,
                                        }
                                    }
                                } else {
                                    Album {
                                        id: album_id.parse().unwrap_or(0),
                                        title: "Unknown".to_string(),
                                        number_of_tracks: None,
                                        release_date: None,
                                        cover: None,
                                        artist: None,
                                        audio_quality: None,
                                        media_metadata: None,
                                        added_at: None,
                                    }
                                };

                                let artists = extract_all_artists_from_track(track_obj, &artist_map);
                                let track = Track {
                                    id: track_id_str.parse().unwrap_or(0),
                                    title: title.to_string(),
                                    duration,
                                    artist: artists.first().map(|a| a.clone()),
                                    artists,
                                    album,
                                    audio_quality: None,
                                    media_metadata: None,
                                    added_at: None,
                                };
                                tracks.push(track);
                            }
                        }
                    }
                }
            }
            }
        }
        }

        Ok(Page {
            total: tracks.len() as u32,
            items: tracks,
        })
    }

    // ── Lyrics ───────────────────────────────────────────────────────────────

    pub async fn get_track_lyrics(&self, track_id: u64) -> Result<LyricsResponse> {
        self.get(&format!("/tracks/{track_id}/lyrics"), &[]).await
    }

    // ── Playback ──────────────────────────────────────────────────────────────

    /// Fetch raw bytes from a public URL (e.g. Tidal's cover art CDN).
    pub async fn fetch_bytes(&self, url: &str) -> Result<Vec<u8>> {
        tracing::debug!("Fetching image bytes from CDN");
        let resp = self.http.get(url).send().await?;
        let status = resp.status();
        tracing::debug!("Image fetch response: {}", status.as_u16());

        let bytes = resp.error_for_status().map_err(|e| {
            tracing::error!("Failed to fetch image: {}", e);
            e
        })?.bytes().await?;

        tracing::debug!("Image fetched successfully, size: {} bytes", bytes.len());
        Ok(bytes.to_vec())
    }

    async fn delete(&self, path: &str) -> Result<()> {
        let token = self.token.read().await.clone();
        let url = format!("{BASE}{path}");

        let mut all_params: Vec<(&str, String)> = vec![
            ("countryCode", self.config.country_code.clone()),
        ];
        if let Some(sid) = &self.config.session_id {
            all_params.push(("sessionId", sid.clone()));
        }

        self.http
            .delete(&url)
            .bearer_auth(&token)
            .header("x-tidal-client-version", CLIENT_VERSION)
            .query(&all_params)
            .send()
            .await
            .context("HTTP DELETE failed")?
            .error_for_status()?;
        Ok(())
    }

    pub async fn add_favorite_track(&self, track_id: u64) -> Result<()> {
        let uid = self.uid()?;
        self.post_form(
            &format!("/users/{uid}/favorites/tracks"),
            &[("trackId", track_id.to_string())],
        ).await
    }

    pub async fn follow_artist(&self, artist_id: u64) -> Result<()> {
        let uid = self.uid()?;
        self.post_form(
            &format!("/users/{uid}/favorites/artists"),
            &[("artistId", artist_id.to_string())],
        ).await
    }

    pub async fn remove_favorite_track(&self, track_id: u64) -> Result<()> {
        let uid = self.uid()?;
        self.delete(&format!("/users/{uid}/favorites/tracks/{track_id}")).await
    }

    pub async fn unfollow_artist(&self, artist_id: u64) -> Result<()> {
        let uid = self.uid()?;
        self.delete(&format!("/users/{uid}/favorites/artists/{artist_id}")).await
    }

    pub async fn get_stream_url(&self, track_id: u64) -> Result<String> {
        const QUALITIES: &[&str] = &["HI_RES_LOSSLESS", "LOSSLESS", "HIGH"];
        let path = format!("/tracks/{track_id}/playbackinfopostpaywall");

        for &quality in QUALITIES {
            let result: Result<PlaybackInfo> = self.get(
                &path,
                &[
                    ("audioquality", quality.to_string()),
                    ("playbackmode", "STREAM".to_string()),
                    ("assetpresentation", "FULL".to_string()),
                ],
            ).await;

            match result {
                Ok(info) => {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(&info.manifest)
                        .context("base64 decode of manifest")?;
                    match info.manifest_mime_type.as_str() {
                        "application/vnd.tidal.bts" => {
                            let manifest: BtsManifest = serde_json::from_slice(&bytes)
                                .context("parse BTS manifest")?;
                            if let Some(url) = manifest.urls.into_iter().next() {
                                return Ok(url);
                            }
                        }
                        "application/dash+xml" => {
                            let xml = String::from_utf8_lossy(&bytes);
                            let path = dash_to_hls(track_id, &xml)
                                .context("convert DASH manifest to HLS")?;
                            return Ok(path);
                        }
                        _ => {}
                    }
                }
                Err(e) => {
                    let status = e.downcast_ref::<reqwest::Error>()
                        .and_then(|re| re.status());
                    let entitlement_denied = matches!(
                        status,
                        Some(reqwest::StatusCode::UNAUTHORIZED) | Some(reqwest::StatusCode::FORBIDDEN)
                    );
                    if entitlement_denied {
                        continue;
                    }
                    return Err(e);
                }
            }
        }

        Err(anyhow::anyhow!("no stream URL available for track {track_id}"))
    }

    async fn get_mixes(&self, endpoint: &str) -> Result<Vec<Playlist>> {
        let token = self.token.read().await.clone();
        let url = format!("{OPENAPI_BASE}{endpoint}?locale=en-US&include=items.items");

        tracing::debug!("API request: GET {endpoint}");

        let resp = self
            .http
            .get(&url)
            .bearer_auth(&token)
            .header("Accept", "application/vnd.api+json")
            .send()
            .await?;

        if !resp.status().is_success() {
            anyhow::bail!("HTTP {}", resp.status());
        }

        let body = resp.text().await?;
        let api_resp: serde_json::Value = serde_json::from_str(&body)?;

        let mut playlists = Vec::new();

        // Build a map of playlist IDs to their details from the included array
        let mut playlist_map = HashMap::new();
        if let Some(included) = api_resp.get("included").and_then(|v| v.as_array()) {
            for item in included {
                if let Some("playlists") = item.get("type").and_then(|v| v.as_str()) {
                    if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                        playlist_map.insert(id.to_string(), item.clone());
                    }
                }
            }
        }

        // Use the order from the data array to create playlists in the correct order
        if let Some(data) = api_resp.get("data").and_then(|v| v.as_array()) {
            if !data.is_empty() {
                for item_ref in data {
                    if let Some(id) = item_ref.get("id").and_then(|v| v.as_str()) {
                        if let Some(playlist_obj) = playlist_map.get(id) {
                            if let Some(attrs) = playlist_obj.get("attributes").and_then(|v| v.as_object()) {
                                let title = attrs.get("name")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                let description = attrs.get("description")
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.to_string());
                                let number_of_tracks = attrs.get("numberOfItems")
                                    .and_then(|v| v.as_u64())
                                    .map(|n| n as u32);

                                playlists.push(Playlist {
                                    uuid: id.to_string(),
                                    title,
                                    number_of_tracks,
                                    description,
                                    added_at: None,
                                });
                            }
                        }
                    }
                }
            }
        }

        // Fallback: if data array was empty or missing, use all playlists from included
        if playlists.is_empty() {
            for (_, playlist_obj) in playlist_map.iter() {
                if let Some(attrs) = playlist_obj.get("attributes").and_then(|v| v.as_object()) {
                    if let Some(id) = playlist_obj.get("id").and_then(|v| v.as_str()) {
                        let title = attrs.get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let description = attrs.get("description")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        let number_of_tracks = attrs.get("numberOfItems")
                            .and_then(|v| v.as_u64())
                            .map(|n| n as u32);

                        playlists.push(Playlist {
                            uuid: id.to_string(),
                            title,
                            number_of_tracks,
                            description,
                            added_at: None,
                        });
                    }
                }
            }
            playlists.sort_by(|a, b| {
                let get_num = |s: &str| {
                    s.split_whitespace()
                        .last()
                        .and_then(|w| w.parse::<u32>().ok())
                };
                let a_num = get_num(&a.title);
                let b_num = get_num(&b.title);
                match (a_num, b_num) {
                    (Some(a), Some(b)) => a.cmp(&b),
                    _ => a.title.cmp(&b.title),
                }
            });
        }

        Ok(playlists)
    }

    pub async fn get_daily_mixes(&self) -> Result<Vec<Playlist>> {
        self.get_mixes("/userDailyMixes/me").await
    }

    pub async fn get_discovery_mixes(&self) -> Result<Vec<Playlist>> {
        self.get_mixes("/userDiscoveryMixes/me").await
    }

    pub async fn get_mix_tracks(&self, mix_id: &str, _offset: u32) -> Result<(Vec<Track>, u32)> {
        let token = self.token.read().await.clone();
        let url = format!("{OPENAPI_BASE}/playlists/{mix_id}?countryCode=US&include=items.artists,items.albums,items.albums.coverArt");

        tracing::debug!("API request: GET /playlists/{} with include=items.artists,items.albums,items.albums.coverArt", mix_id);

        let resp = self
            .http
            .get(&url)
            .bearer_auth(&token)
            .header("Accept", "application/vnd.api+json")
            .send()
            .await?;

        let status = resp.status();
        tracing::debug!("API response: {} /playlists/{}", status, mix_id);

        if !status.is_success() {
            let body = resp.text().await?;
            tracing::error!("API error {} on /playlists/{}: {}", status, mix_id, body);
            anyhow::bail!("HTTP {}", status);
        }

        let body = resp.text().await?;
        let api_resp: serde_json::Value = serde_json::from_str(&body)?;

        parse_v2_playlist_tracks(&api_resp)
    }

    pub async fn get_new_release_mixes(&self) -> Result<Vec<Playlist>> {
        self.get_mixes("/userNewReleaseMixes/me").await
    }
}

// ── DASH → HLS conversion ─────────────────────────────────────────────────────

/// Convert a Tidal DASH manifest to an HLS playlist served via local HTTP.
fn dash_to_hls(track_id: u64, xml: &str) -> anyhow::Result<String> {
    let init_url = dash_attr(xml, "initialization")
        .context("no initialization URL in DASH manifest")?;
    let media_tmpl = dash_attr(xml, "media")
        .context("no media template in DASH manifest")?;
    let timescale: f64 = dash_attr(xml, "timescale")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1.0);
    let start_num: u64 = dash_attr(xml, "startNumber")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    let durations = dash_segment_durations(xml, timescale);
    anyhow::ensure!(!durations.is_empty(), "no segments in DASH manifest");

    let target = durations.iter().cloned().fold(0f64, f64::max).ceil() as u64;
    let mut m3u8 = format!(
        "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:{target}\n#EXT-X-MAP:URI=\"{init_url}\"\n"
    );
    for (i, dur) in durations.iter().enumerate() {
        m3u8.push_str(&format!("#EXTINF:{dur:.5},\n"));
        m3u8.push_str(&media_tmpl.replace("$Number$", &(start_num + i as u64).to_string()));
        m3u8.push('\n');
    }
    m3u8.push_str("#EXT-X-ENDLIST\n");

    std::fs::write(format!("/tmp/riptide_hls_{track_id}.m3u8"), &m3u8)
        .context("write HLS playlist")?;
    Ok(format!("http://127.0.0.1:{}/{track_id}.m3u8", crate::manifest::PORT))
}

/// Extract an XML attribute value by name, checking that it isn't a substring
/// of a longer attribute name (e.g. `d` must not match `id`).
fn dash_attr(xml: &str, name: &str) -> Option<String> {
    let needle = format!("{}=\"", name);
    let mut haystack = xml;
    while let Some(pos) = haystack.find(&needle) {
        let before = pos
            .checked_sub(1)
            .and_then(|i| haystack.as_bytes().get(i).copied())
            .map(|b| b as char)
            .unwrap_or(' ');
        if !before.is_alphanumeric() && before != '_' && before != '-' {
            let start = pos + needle.len();
            let end = haystack[start..].find('"')? + start;
            return Some(haystack[start..end].to_owned());
        }
        haystack = &haystack[pos + needle.len()..];
    }
    None
}

/// Parse `<S d="..." r="..."/>` elements inside `<SegmentTimeline>`.
fn dash_segment_durations(xml: &str, timescale: f64) -> Vec<f64> {
    let mut out = Vec::new();
    let tl_start = match xml.find("<SegmentTimeline>") {
        Some(p) => p,
        None => return out,
    };
    let tl = &xml[tl_start..];
    let tl_end = match tl.find("</SegmentTimeline>") {
        Some(p) => p,
        None => return out,
    };
    let mut rest = &tl[..tl_end];
    while let Some(pos) = rest.find("<S ") {
        let inner_start = pos + 3;
        let inner_end = rest[inner_start..]
            .find("/>")
            .map(|p| p + inner_start)
            .unwrap_or(rest.len());
        let elem = &rest[inner_start..inner_end];
        let d: f64 = dash_attr(elem, "d").and_then(|s| s.parse().ok()).unwrap_or(0.0);
        let r: usize = dash_attr(elem, "r").and_then(|s| s.parse().ok()).unwrap_or(0);
        let dur = d / timescale;
        for _ in 0..=r {
            out.push(dur);
        }
        rest = &rest[inner_end..];
    }
    out
}
