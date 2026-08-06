use std::collections::HashMap;
use anyhow::Result;
use super::models::{Album, Page, Track};
use super::client::{build_artist_map, extract_all_artists_from_track, parse_iso_duration};
use reqwest::Client;
use std::sync::Arc;
use tokio::sync::RwLock;

pub struct RadioClient {
    http: Client,
    token: Arc<RwLock<String>>,
}

impl RadioClient {
    pub fn new(http: Client, token: Arc<RwLock<String>>) -> Self {
        Self { http, token }
    }

    pub async fn fetch_playlist(&self, url: &str, endpoint_name: &str) -> Result<Page<Track>> {
        let token = self.token.read().await.clone();
        let res = self.http
            .get(url)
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
            tracing::error!("API error {} fetching {}: {}", status, endpoint_name, body);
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
}
