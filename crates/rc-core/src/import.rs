use crate::api::SoundCloudApi;
use crate::models::Track;
use crate::portable_lists::{ImportedTrackStub, split_artist_title};
use anyhow::{Result, anyhow, bail};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalPlatform {
    Spotify,
    YandexMusic,
    VkMusic,
    Deezer,
    YouTubeMusic,
    File,
}

impl ExternalPlatform {
    pub fn title(self) -> &'static str {
        match self {
            Self::Spotify => "Spotify",
            Self::YandexMusic => rc_net::loc("Yandex Music", "Яндекс Музыка"),
            Self::VkMusic => rc_net::loc("VK Music", "VK Музыка"),
            Self::Deezer => "Deezer",
            Self::YouTubeMusic => "YouTube Music",
            Self::File => rc_net::loc("File", "Файл"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlaylistImportReport {
    pub platform: ExternalPlatform,
    pub playlist_title: Option<String>,
    pub total_found: usize,
    pub rows: Vec<PlaylistImportRow>,
}

#[derive(Debug, Clone)]
pub struct PlaylistImportRow {
    pub query: String,
    pub candidates: Vec<Track>,
    pub selected: Option<u64>,
    pub lookup_failed: bool,
}

/// Live progress snapshot emitted while matching imported tracks on SoundCloud.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportProgress {
    pub done: usize,
    pub total: usize,
    pub matched: usize,
}

/// Strips Spotify regional path prefixes such as `/intl-ru/` or `/intl-pt-br/`.
fn strip_spotify_intl_prefix(path: &str) -> &str {
    if let Some(rest) = path.strip_prefix("/intl-")
        && let Some((_, tail)) = rest.split_once('/')
    {
        return &path[path.len() - tail.len() - 1..];
    }
    path
}

pub fn detect_platform(raw: &str) -> Option<ExternalPlatform> {
    let url = url::Url::parse(raw.trim()).ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    match (url.host_str()?, url.path()) {
        ("open.spotify.com", path) => {
            let clean = strip_spotify_intl_prefix(path);
            (clean.starts_with("/playlist/") || clean.starts_with("/embed/playlist/"))
                .then_some(ExternalPlatform::Spotify)
        }
        ("music.yandex.ru" | "music.yandex.com" | "music.yandex.kz" | "music.yandex.by", _) => {
            Some(ExternalPlatform::YandexMusic)
        }
        ("vk.com" | "vk.ru" | "m.vk.com" | "m.vk.ru" | "www.vk.com" | "www.vk.ru", path)
            if path.starts_with("/music/playlist/")
                || path.starts_with("/audio_playlist")
                || path.starts_with("/audios")
                || vk_track_ids(path).is_some()
                || url
                    .query_pairs()
                    .any(|(key, value)| key == "z" && value.starts_with("audio_playlist")) =>
        {
            Some(ExternalPlatform::VkMusic)
        }
        ("deezer.com" | "www.deezer.com", path) if path.contains("/playlist/") => {
            Some(ExternalPlatform::Deezer)
        }
        ("music.youtube.com" | "www.youtube.com" | "youtube.com", "/playlist") => {
            Some(ExternalPlatform::YouTubeMusic)
        }
        ("music.youtube.com" | "www.youtube.com" | "youtube.com", "/watch")
            if url.query_pairs().any(|(key, value)| key == "list" && !value.trim().is_empty()) =>
        {
            Some(ExternalPlatform::YouTubeMusic)
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum YandexPlaylistTarget {
    Uuid(String),
    UserPlaylist { user: String, kind: String },
}

fn parse_yandex_playlist_target(raw: &str) -> Option<YandexPlaylistTarget> {
    let url = url::Url::parse(raw.trim()).ok()?;
    let segs: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    if segs.len() >= 2 && segs[0] == "playlists" {
        let uuid = segs[1].trim();
        if !uuid.is_empty() {
            return Some(YandexPlaylistTarget::Uuid(uuid.to_string()));
        }
    }
    if segs.len() >= 4 && segs[0] == "users" && segs[2] == "playlists" {
        let user = segs[1].trim();
        let kind = segs[3].trim();
        if !user.is_empty() && !kind.is_empty() {
            return Some(YandexPlaylistTarget::UserPlaylist {
                user: user.to_string(),
                kind: kind.to_string(),
            });
        }
    }
    None
}

/// A shared VK audio URL identifies one recording, not a playlist.
fn vk_track_ids(path: &str) -> Option<(i64, i64)> {
    let raw = path.strip_prefix("/audio")?.trim_end_matches('/');
    let mut parts = raw.split('_');
    let owner = parts.next()?.parse().ok()?;
    let track = parts.next()?.parse().ok()?;
    Some((owner, track))
}

/// Converts a Spotify / VK playlist link into its public lightweight embed URL.
pub fn normalize_public_playlist_url(platform: ExternalPlatform, url: &str) -> String {
    let trimmed = url.trim();
    if platform == ExternalPlatform::Spotify
        && let Ok(mut parsed) = url::Url::parse(trimmed)
    {
        let clean = strip_spotify_intl_prefix(parsed.path()).to_owned();
        if !clean.starts_with("/embed/") {
            parsed.set_path(&format!("/embed{clean}"));
        } else if clean != parsed.path() {
            parsed.set_path(&clean);
        }
        return parsed.to_string();
    }
    if platform == ExternalPlatform::VkMusic
        && let Ok(mut parsed) = url::Url::parse(trimmed)
    {
        let playlist = parsed.query_pairs().find_map(|(key, value)| {
            if key != "z" {
                return None;
            }
            value.strip_prefix("audio_playlist").map(str::to_owned)
        });
        if let Some(id) = playlist {
            let id = id.split('/').next().unwrap_or_default();
            parsed.set_path(&format!("/music/playlist/{id}"));
            parsed.set_query(None);
        } else if let Some(id) = parsed
            .path()
            .strip_prefix("/audio_playlist")
            .map(str::to_owned)
        {
            parsed.set_path(&format!("/music/playlist/{id}"));
        }
        parsed.set_fragment(None);
        return parsed.to_string();
    }
    trimmed.to_string()
}

/// Extracts `<script id="__NEXT_DATA__" ...>...</script>` regardless of attribute order or extras.
fn extract_next_data_json(html: &str) -> Option<&str> {
    let mut cursor = html;
    while let Some(pos) = cursor.find("<script") {
        let rest = &cursor[pos..];
        let gt = rest.find('>')?;
        let open_tag = &rest[..gt];
        if open_tag.contains("id=\"__NEXT_DATA__\"") || open_tag.contains("id='__NEXT_DATA__'") {
            let body = &rest[gt + 1..];
            let end = body.find("</script>")?;
            return Some(body[..end].trim());
        }
        cursor = &rest[gt + 1..];
    }
    None
}

/// Extracts `(artist, title)` track stubs from public Spotify / Yandex Music / VK playlist HTML/JSON payloads.
pub fn parse_external_playlist_html(
    platform: ExternalPlatform,
    html: &str,
) -> Vec<ImportedTrackStub> {
    let mut out = Vec::new();
    match platform {
        ExternalPlatform::Spotify => {
            if let Some(json_str) = extract_next_data_json(html)
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str)
            {
                collect_spotify_tracklist(&val, &mut out);
            }
        }
        ExternalPlatform::YandexMusic => {
            // Yandex public playlist HTML embeds JSON objects with `"title":"..."`, nested `"albums":[...]`,
            // and `"artists":[{"name":"..."}]`.
            collect_yandex_json_tracks(html, &mut out);
            if out.is_empty() && html.contains("&quot;title&quot;") {
                collect_yandex_json_tracks(&html.replace("&quot;", "\""), &mut out);
            }
            if out.is_empty() {
                for part in html.split("<script").skip(1) {
                    if let Some((_, body)) = part.split_once('>')
                        && let Some((json, _)) = body.split_once("</script>")
                        && let Ok(value) = serde_json::from_str::<serde_json::Value>(json.trim())
                    {
                        collect_structured_tracks(&value, &mut out);
                        if !out.is_empty() {
                            break;
                        }
                    }
                }
            }
        }
        ExternalPlatform::File | ExternalPlatform::YouTubeMusic | ExternalPlatform::Deezer => {}
        ExternalPlatform::VkMusic => {
            // VK public playlist HTML embeds `data-audio="[id,owner,url,"Title","Artist",dur,...]"`.
            collect_vk_tracks(html, &mut out, None);
        }
    }
    out
}

type YandexPlaylistPage = (Option<String>, Option<usize>, usize, Vec<ImportedTrackStub>);

/// Parses a Yandex Music public API playlist JSON payload (`api.music.yandex.net`).
/// Returns `(playlist_title, total_track_count, raw_entry_count, parsed_stubs)`.
fn parse_yandex_api_playlist_json(raw: &str) -> Result<YandexPlaylistPage> {
    let val: serde_json::Value = serde_json::from_str(raw)?;
    let result = val
        .get("result")
        .ok_or_else(|| anyhow!("Яндекс Музыка вернула неожиданный ответ API"))?;
    let title = result
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let track_count = result
        .get("trackCount")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);
    let items = result
        .get("tracks")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow!("Яндекс Музыка не вернула список треков в API"))?;
    let mut stubs = Vec::with_capacity(items.len());
    for entry in items {
        let tr = entry.get("track").unwrap_or(entry);
        let Some(t_title) = tr
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let artist = tr
            .get("artists")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter().find_map(|a| {
                    a.get("name")
                        .and_then(|n| n.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
            })
            .unwrap_or_default()
            .to_owned();
        let duration_secs = tr
            .get("durationMs")
            .and_then(|v| v.as_u64())
            .map(|ms| ms / 1000);
        stubs.push(ImportedTrackStub {
            artist,
            title: t_title.to_owned(),
            duration_secs,
            url: None,
        });
    }
    Ok((title, track_count, items.len(), stubs))
}

async fn yandex_api_playlist(
    api: &SoundCloudApi,
    target: &YandexPlaylistTarget,
    limit: usize,
) -> Result<(Option<String>, Vec<ImportedTrackStub>)> {
    let mut base = match target {
        YandexPlaylistTarget::Uuid(uuid) => {
            let mut u = url::Url::parse("https://api.music.yandex.net/playlist/")?;
            u.path_segments_mut()
                .map_err(|_| anyhow!("Некорректный адрес API Яндекс Музыки"))?
                .push(uuid);
            u
        }
        YandexPlaylistTarget::UserPlaylist { user, kind } => {
            let mut u = url::Url::parse("https://api.music.yandex.net/users/")?;
            u.path_segments_mut()
                .map_err(|_| anyhow!("Некорректный адрес API Яндекс Музыки"))?
                .push(user)
                .push("playlists")
                .push(kind);
            u
        }
    };

    let resp = api.net().get_bytes(base.as_str(), &[]).await?;
    if !resp.status.is_success() {
        let code = resp.status.as_u16();
        if code == 451 {
            bail!(
                "{}",
                rc_net::loc(
                    "Yandex Music API: HTTP 451 (geo-blocked). If a VPN is enabled, disable it or exclude api.music.yandex.net and music.yandex.ru.",
                    "Яндекс Музыка API: HTTP 451 (геоблокировка). Если включён VPN, выключи его или добавь api.music.yandex.net и music.yandex.ru в исключения VPN.",
                )
            );
        }
        bail!("Яндекс Музыка API: HTTP {code}");
    }
    let (playlist_title, total_count, first_raw_len, mut stubs) =
        parse_yandex_api_playlist_json(&resp.text()?)?;

    // Normally the single call returns every track (tested with 1605 tracks).
    // If Yandex ever paginates the response, fetch the remaining pages automatically.
    let mut fetched_raw = first_raw_len;
    if let Some(expected) = total_count
        && first_raw_len > 0
        && fetched_raw < expected
        && stubs.len() < limit
    {
        let page_size = first_raw_len;
        let mut page = 1usize;
        while fetched_raw < expected && stubs.len() < limit && page < 200 {
            base.query_pairs_mut()
                .clear()
                .append_pair("page", &page.to_string())
                .append_pair("pageSize", &page_size.to_string());
            let page_resp = api.net().get_bytes(base.as_str(), &[]).await?;
            if !page_resp.status.is_success() {
                break;
            }
            let (_, _, raw_len, page_stubs) =
                parse_yandex_api_playlist_json(&page_resp.text()?)?;
            if raw_len == 0 {
                break;
            }
            fetched_raw += raw_len;
            stubs.extend(page_stubs);
            page += 1;
        }
    }

    if stubs.len() > limit {
        stubs.truncate(limit);
    }
    Ok((playlist_title, stubs))
}

/// Fetches a public Spotify / Yandex Music / VK / Deezer / YouTube playlist and matches its tracks on SoundCloud.
pub async fn import_external_playlist(
    api: &SoundCloudApi,
    url: &str,
    max_tracks: usize,
) -> Result<PlaylistImportReport> {
    import_external_playlist_with_progress(api, url, max_tracks, None, |_| {}).await
}

/// Same as [`import_external_playlist`], with optional cancellation flag and live progress callback.
pub async fn import_external_playlist_with_progress<F>(
    api: &SoundCloudApi,
    url: &str,
    max_tracks: usize,
    cancel: Option<Arc<AtomicBool>>,
    on_progress: F,
) -> Result<PlaylistImportReport>
where
    F: Fn(ImportProgress) + Send + Sync + 'static,
{
    let platform = detect_platform(url).ok_or_else(|| {
        anyhow!(
            "Поддерживаются ссылки на плейлисты Spotify, Яндекс Музыки, VK, Deezer и YouTube Music."
        )
    })?;
    let mut playlist_title: Option<String> = None;
    let stubs = match platform {
        ExternalPlatform::YouTubeMusic => youtube_playlist(api, url, max_tracks).await?,
        ExternalPlatform::Deezer => deezer_playlist(api, url, max_tracks).await?,
        ExternalPlatform::YandexMusic => {
            let api_err = if let Some(target) = parse_yandex_playlist_target(url) {
                match yandex_api_playlist(api, &target, max_tracks).await {
                    Ok((title, tracks)) if !tracks.is_empty() => {
                        playlist_title = title;
                        Some(Ok(tracks))
                    }
                    Ok(_) => Some(Err(anyhow!("Яндекс Музыка API вернул пустой плейлист"))),
                    Err(e) => Some(Err(e)),
                }
            } else {
                None
            };
            match api_err {
                Some(Ok(tracks)) => tracks,
                other => {
                    let fetch_url = normalize_public_playlist_url(platform, url);
                    let resp = api.net().get_bytes(&fetch_url, &[]).await?;
                    if !resp.status.is_success() {
                        if let Some(Err(e)) = other {
                            return Err(e);
                        }
                        let code = resp.status.as_u16();
                        if code == 451 {
                            bail!(
                                "{}",
                                rc_net::loc(
                                    "Yandex Music: HTTP 451 (geo-blocked). Disable your VPN or exclude music.yandex.ru and api.music.yandex.net.",
                                    "Яндекс Музыка: HTTP 451 (геоблокировка). Выключи VPN или добавь music.yandex.ru и api.music.yandex.net в исключения VPN.",
                                )
                            );
                        }
                        bail!(
                            "{}: HTTP {code}. Проверь, что плейлист публичный и ссылка верная.",
                            platform.title(),
                        );
                    }
                    let html = resp.text()?;
                    let parsed = parse_external_playlist_html(platform, &html);
                    if parsed.is_empty()
                        && let Some(Err(e)) = other
                    {
                        bail!("{e:#}");
                    }
                    parsed
                }
            }
        }
        _ => {
            let fetch_url = normalize_public_playlist_url(platform, url);
            let resp = api.net().get_bytes(&fetch_url, &[]).await?;
            if !resp.status.is_success() {
                bail!(
                    "{}: HTTP {}. Проверь, что плейлист публичный и доступен без входа.",
                    platform.title(),
                    resp.status.as_u16()
                );
            }
            let html = resp.text()?;
            if platform == ExternalPlatform::VkMusic
                && let Some(ids) = url::Url::parse(&fetch_url)
                    .ok()
                    .and_then(|u| vk_track_ids(u.path()))
            {
                let mut tracks = Vec::new();
                collect_vk_tracks(&html, &mut tracks, Some(ids));
                if tracks.is_empty() {
                    bail!(
                        "Это ссылка на отдельный трек VK. VK не вернул данные этого трека в публичном ответе. Для плейлиста скопируй ссылку через «Поделиться»."
                    );
                }
                tracks
            } else {
                if platform == ExternalPlatform::Spotify {
                    playlist_title = extract_spotify_playlist_title(&html);
                }
                parse_external_playlist_html(platform, &html)
            }
        }
    };
    if stubs.is_empty() {
        bail!(
            "{} не вернул список треков. Проверь, что плейлист публичный и доступен без входа.",
            platform.title()
        );
    }

    if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
        bail!("Импорт отменён");
    }

    let report = match_playlist_with_progress(
        api,
        platform,
        playlist_title,
        stubs,
        max_tracks,
        cancel,
        on_progress,
    )
    .await?;
    Ok(report)
}

async fn deezer_playlist(
    api: &SoundCloudApi,
    raw: &str,
    limit: usize,
) -> Result<Vec<ImportedTrackStub>> {
    let source = url::Url::parse(raw.trim())?;
    let id = source
        .path()
        .split("/playlist/")
        .nth(1)
        .and_then(|path| path.trim_end_matches('/').parse::<u64>().ok())
        .ok_or_else(|| anyhow!("Не найден идентификатор плейлиста Deezer"))?;
    let mut tracks = Vec::new();
    let mut index = 0;
    while index < limit {
        let count = (limit - index).min(100);
        let endpoint = format!("https://api.deezer.com/playlist/{id}/tracks?index={index}&limit={count}");
        let response = api.net().get_bytes(&endpoint, &[]).await?;
        anyhow::ensure!(response.status.is_success(), "Deezer: HTTP {}", response.status);
        let value: serde_json::Value = serde_json::from_str(&response.text()?)?;
        let items = value["data"].as_array().ok_or_else(|| anyhow!("Deezer не вернул треки. Проверь доступность плейлиста."))?;
        if items.is_empty() { break; }
        tracks.extend(items.iter().take(count).filter_map(|item| Some(ImportedTrackStub {
            title: item["title"].as_str()?.to_owned(),
            artist: item.pointer("/artist/name").and_then(|v| v.as_str()).unwrap_or_default().to_owned(),
            duration_secs: item["duration"].as_u64(),
            url: None,
        })));
        index += items.len();
        if value["next"].as_str().is_none_or(str::is_empty) { break; }
    }
    Ok(tracks)
}

async fn youtube_playlist(
    api: &SoundCloudApi,
    raw: &str,
    limit: usize,
) -> Result<Vec<ImportedTrackStub>> {
    let source = url::Url::parse(raw.trim())?;
    let id = source
        .query_pairs()
        .find(|(key, _)| key == "list")
        .map(|(_, value)| value.into_owned())
        .ok_or_else(|| anyhow!("Скопируй ссылку на весь плейлист YouTube Music"))?;
    let key = std::env::var("NIMBUS_YOUTUBE_API_KEY")
        .ok().filter(|key| !key.trim().is_empty())
        .ok_or_else(|| anyhow!("Для импорта по ссылке нужен ключ YouTube Data API (NIMBUS_YOUTUBE_API_KEY). Можно выбрать CSV с названиями треков."))?;
    let mut tracks = Vec::new();
    let mut page_token = None;
    while tracks.len() < limit {
        let mut endpoint = url::Url::parse("https://www.googleapis.com/youtube/v3/playlistItems")?;
        endpoint
            .query_pairs_mut()
            .append_pair("key", &key)
            .append_pair("playlistId", &id)
            .append_pair("part", "snippet")
            .append_pair("maxResults", "50");
        if let Some(token) = page_token.as_deref() {
            endpoint.query_pairs_mut().append_pair("pageToken", token);
        }
        let response = api
            .net()
            .get_bytes(endpoint.as_str(), &[])
            .await
            .map_err(|_| {
                anyhow!("YouTube не ответил. Проверь сеть, ключ и доступность плейлиста.")
            })?;
        let value: serde_json::Value = serde_json::from_str(
            &response
                .text()
                .map_err(|_| anyhow!("Не удалось прочитать ответ YouTube"))?,
        )?;
        let items = value
            .get("items")
            .and_then(|value| value.as_array())
            .ok_or_else(|| anyhow!("YouTube не вернул плейлист. Проверь ключ, квоту и доступ."))?;
        for entry in items {
            let snippet = &entry["snippet"];
            let Some(title) = snippet["title"].as_str() else {
                continue;
            };
            if matches!(title, "Private video" | "Deleted video") {
                continue;
            }
            let owner = snippet["videoOwnerChannelTitle"]
                .as_str()
                .unwrap_or_default();
            let (mut artist, title) = split_artist_title(title);
            if artist.is_empty() {
                artist = owner.trim_end_matches(" - Topic").to_owned();
            }
            tracks.push(ImportedTrackStub {
                title,
                artist,
                duration_secs: None,
                url: None,
            });
            if tracks.len() == limit {
                break;
            }
        }
        let next = value["nextPageToken"].as_str().map(str::to_owned);
        if next.is_none() || next == page_token {
            break;
        }
        page_token = next;
    }
    Ok(tracks)
}

/// Look up each source track and preserve playlist order and review choices.
pub async fn match_playlist(
    api: &SoundCloudApi,
    platform: ExternalPlatform,
    stubs: Vec<ImportedTrackStub>,
    max_tracks: usize,
) -> PlaylistImportReport {
    match_playlist_with_progress(api, platform, None, stubs, max_tracks, None, |_| {})
        .await
        .expect("uncancelled match_playlist cannot fail")
}

/// Look up each source track concurrently while preserving playlist order,
/// reporting live progress, and honoring optional cancellation.
pub async fn match_playlist_with_progress<F>(
    api: &SoundCloudApi,
    platform: ExternalPlatform,
    playlist_title: Option<String>,
    stubs: Vec<ImportedTrackStub>,
    max_tracks: usize,
    cancel: Option<Arc<AtomicBool>>,
    on_progress: F,
) -> Result<PlaylistImportReport>
where
    F: Fn(ImportProgress) + Send + Sync + 'static,
{
    let total_found = stubs.len();
    let work: Vec<(usize, ImportedTrackStub)> = stubs
        .into_iter()
        .take(max_tracks)
        .enumerate()
        .collect();
    let total = work.len();
    if total > 0 {
        on_progress(ImportProgress {
            done: 0,
            total,
            matched: 0,
        });
    }

    use futures_util::{StreamExt, stream};
    let done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let matched = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let on_progress = Arc::new(on_progress);
    let cancel_inner = cancel.clone();

    let mut indexed_rows: Vec<(usize, PlaylistImportRow)> = stream::iter(work)
        .map(|(idx, stub)| {
            let done = done.clone();
            let matched = matched.clone();
            let on_progress = on_progress.clone();
            let cancel = cancel_inner.clone();
            async move {
                if idx > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                }
                if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
                    return None;
                }
                let query = if stub.artist.is_empty() {
                    stub.title.clone()
                } else {
                    format!("{} {}", stub.artist, stub.title)
                };
                let (candidates, lookup_failed) = match tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    api.search_tracks(&query, 8),
                )
                .await
                {
                    Ok(Ok(candidates)) => (candidates, false),
                    _ => (Vec::new(), true),
                };
                let selected =
                    pick_best_soundcloud_match(&stub, &candidates).map(|track| track.id);
                let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                let m = if selected.is_some() {
                    matched.fetch_add(1, Ordering::Relaxed) + 1
                } else {
                    matched.load(Ordering::Relaxed)
                };
                on_progress(ImportProgress {
                    done: d,
                    total,
                    matched: m,
                });
                Some((
                    idx,
                    PlaylistImportRow {
                        query,
                        candidates,
                        selected,
                        lookup_failed,
                    },
                ))
            }
        })
        .buffer_unordered(2)
        .filter_map(|item| async move { item })
        .collect()
        .await;

    if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
        bail!("Импорт отменён");
    }

    indexed_rows.sort_by_key(|(idx, _)| *idx);
    let rows = indexed_rows.into_iter().map(|(_, row)| row).collect();
    Ok(PlaylistImportReport {
        platform,
        playlist_title,
        total_found,
        rows,
    })
}

/// Scores SoundCloud search candidates against an imported stub (title + artist + duration tolerance).
pub fn pick_best_soundcloud_match(stub: &ImportedTrackStub, candidates: &[Track]) -> Option<Track> {
    let want_title = normalize_cmp(&stub.title);
    let want_artist = normalize_cmp(&stub.artist);
    let mut best_score = 0.0f32;
    let mut best_track: Option<Track> = None;

    for tr in candidates.iter().take(8) {
        let t_norm = normalize_cmp(&tr.title);
        let a_norm = normalize_cmp(tr.user.display_name());
        let mut score = 0.0f32;

        if !want_title.is_empty() && (t_norm.contains(&want_title) || want_title.contains(&t_norm))
        {
            score += 0.60;
        } else {
            score += token_overlap(&want_title, &t_norm) * 0.55;
        }
        if !want_artist.is_empty() {
            if a_norm.contains(&want_artist) || t_norm.contains(&want_artist) {
                score += 0.30;
            } else {
                score += token_overlap(&want_artist, &format!("{a_norm} {t_norm}")) * 0.25;
            }
        }
        if let Some(want_dur) = stub.duration_secs {
            let got_dur = tr.duration_ms() / 1000;
            if got_dur.abs_diff(want_dur) <= 12 {
                score += 0.15;
            }
        }
        if score > best_score {
            best_score = score;
            best_track = Some(tr.clone());
        }
    }

    if best_score >= 0.45 { best_track } else { None }
}

fn normalize_cmp(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c.is_whitespace() {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn token_overlap(a: &str, b: &str) -> f32 {
    let ta: Vec<&str> = a.split_whitespace().collect();
    if ta.is_empty() {
        return 0.0;
    }
    let hits = ta.iter().filter(|w| b.contains(**w)).count();
    hits as f32 / ta.len() as f32
}

fn extract_spotify_playlist_title(html: &str) -> Option<String> {
    let json_str = extract_next_data_json(html)?;
    let val = serde_json::from_str::<serde_json::Value>(json_str).ok()?;
    let entity = val.pointer("/props/pageProps/state/data/entity")?;
    entity
        .get("name")
        .or_else(|| entity.get("title"))
        .and_then(|v| v.as_str())
        .map(|s| s.replace('\u{00a0}', " ").trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn collect_spotify_tracklist(val: &serde_json::Value, out: &mut Vec<ImportedTrackStub>) {
    match val {
        serde_json::Value::Object(map) => {
            if let Some(arr) = map.get("trackList").and_then(|v| v.as_array()) {
                for item in arr {
                    let title = item
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .replace('\u{00a0}', " ");
                    let title = title.trim();
                    let raw_artist = item
                        .get("subtitle")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    // Spotify separates multiple artists with `,\u{00a0}` — split before replacing
                    // NBSP so solo/band names containing regular `, ` (e.g. "Tyler, The Creator")
                    // stay intact.
                    let artist = raw_artist
                        .split(",\u{00a0}")
                        .next()
                        .unwrap_or("")
                        .replace('\u{00a0}', " ");
                    let artist = artist.trim();
                    let dur = item
                        .get("duration")
                        .and_then(|v| v.as_u64())
                        .map(|ms| ms / 1000);
                    if !title.is_empty() {
                        out.push(ImportedTrackStub {
                            artist: artist.to_string(),
                            title: title.to_string(),
                            duration_secs: dur,
                            url: None,
                        });
                    }
                }
                return;
            }
            for v in map.values() {
                collect_spotify_tracklist(v, out);
            }
        }
        serde_json::Value::Array(arr) => {
            for v in arr {
                collect_spotify_tracklist(v, out);
            }
        }
        _ => {}
    }
}

fn collect_structured_tracks(value: &serde_json::Value, out: &mut Vec<ImportedTrackStub>) {
    if out.len() >= 10_000 { return; }
    match value {
        serde_json::Value::Object(obj) => {
            if let Some(title) = value["title"].as_str().or_else(|| value["name"].as_str())
                && let Some(artist) = value.pointer("/artists/0/name")
                    .or_else(|| value.pointer("/byArtist/name"))
                    .or_else(|| value.pointer("/byArtist/0/name")).and_then(|a| a.as_str())
                && !title.trim().is_empty() && !artist.trim().is_empty() {
                out.push(ImportedTrackStub { title: title.into(), artist: artist.into(), duration_secs: value["durationMs"].as_u64().map(|n| n/1000), url: None });
            } else {
                for child in obj.values() { collect_structured_tracks(child, out); }
            }
        }
        serde_json::Value::Array(items) => for v in items { collect_structured_tracks(v, out); },
        _ => {}
    }
}

/// Skips one balanced JSON array (`[...]`) starting at `s` (which must begin with `[`).
/// Returns the byte offset just past the matching `]`, respecting quoted strings and escapes.
fn skip_json_array(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'[') {
        return None;
    }
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'[' => depth += 1,
            b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// Finds `"artists":` in the current track object while skipping nested `"albums":[...]`
/// so album `"title"` fields are never confused with the track's own `"title"`.
/// Stops if another top-level `"title":` or `"playlistUuid":` appears first.
fn find_track_artists_after_title(window: &str) -> Option<&str> {
    let mut pos = 0usize;
    while pos < window.len() {
        let rest = &window[pos..];
        let next_artists = rest.find("\"artists\":");
        let next_albums = rest.find("\"albums\":");
        let next_title = rest.find("\"title\":");
        let next_pl = rest.find("\"playlistUuid\":");

        let stop_at = match (next_title, next_pl) {
            (Some(t), Some(p)) => Some(t.min(p)),
            (t, p) => t.or(p),
        };
        if let Some(ai) = next_artists {
            let album_first = next_albums.is_some_and(|bi| bi < ai);
            if let Some(si) = stop_at
                && si < ai
                && (!album_first || si < next_albums.unwrap_or(usize::MAX))
            {
                return None;
            }
            if album_first {
                let bi = next_albums.unwrap_or(0);
                let after_key = pos + bi + "\"albums\":".len();
                let ws = window[after_key..]
                    .bytes()
                    .take_while(|b| b.is_ascii_whitespace())
                    .count();
                let arr_start = after_key + ws;
                let skipped = skip_json_array(&window[arr_start..])?;
                pos = arr_start + skipped;
                continue;
            }
            return Some(&rest[ai + "\"artists\":".len()..]);
        }
        return None;
    }
    None
}

fn collect_yandex_json_tracks(html: &str, out: &mut Vec<ImportedTrackStub>) {
    const TITLE: &str = "\"title\":";
    let mut cursor = html;
    while let Some(pos) = cursor.find(TITLE) {
        cursor = &cursor[pos + TITLE.len()..];
        let mut titles = serde_json::Deserializer::from_str(cursor).into_iter::<String>();
        let Some(Ok(title)) = titles.next() else {
            continue;
        };
        cursor = &cursor[titles.byte_offset()..];
        let window = &cursor[..cursor.floor_char_boundary(8192)];
        let Some(rest) = find_track_artists_after_title(window) else {
            continue;
        };
        let consumed = window.len() - rest.len() - "\"artists\":".len();
        let mut arrays =
            serde_json::Deserializer::from_str(rest).into_iter::<Vec<serde_json::Value>>();
        let Some(Ok(artists)) = arrays.next() else {
            continue;
        };
        let Some(artist) = artists.iter().find_map(|artist| artist.get("name")?.as_str()) else {
            continue;
        };
        if !title.is_empty() && !artist.is_empty() {
            // `serde_json::Deserializer` has already decoded JSON escape sequences.
            out.push(ImportedTrackStub {
                artist: artist.to_string(),
                title,
                duration_secs: None,
                url: None,
            });
            // Advance past the matched `"artists":[...]` so nested album titles cannot re-match the same artist.
            let skip = consumed + "\"artists\":".len() + arrays.byte_offset();
            if skip <= cursor.len() {
                cursor = &cursor[skip..];
            }
        }
        if out.len() >= 10_000 {
            break;
        }
    }
}

fn collect_vk_tracks(html: &str, out: &mut Vec<ImportedTrackStub>, wanted: Option<(i64, i64)>) {
    let decoded;
    let mut cursor = if !html.contains("data-audio=") && html.contains("data-audio") {
        decoded = html.replace("data-audio = ", "data-audio=").replace("data-audio= ", "data-audio=");
        decoded.as_str()
    } else { html };
    let mut seen = std::collections::HashSet::new();
    while let Some(pos) = cursor.find("data-audio=") {
        let rest = cursor[pos + "data-audio=".len()..].trim_start();
        let Some(quote) = rest.chars().next() else {
            break;
        };
        if quote != '"' && quote != '\'' {
            cursor = rest;
            continue;
        }
        let rest = &rest[1..];
        let Some(end) = rest.find(quote) else { break };
        let decoded = rest[..end]
            .replace("&quot;", "\"")
            .replace("&#34;", "\"")
            .replace("&#39;", "'")
            .replace("&apos;", "'")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&");
        if let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(&decoded)
            && arr.len() >= 6
        {
            let ids = arr[1].as_i64().zip(arr[0].as_i64());
            let title = arr[3].as_str().unwrap_or("").trim();
            let artist = arr[4].as_str().unwrap_or("").trim();
            if !title.is_empty()
                && wanted.is_none_or(|id| ids == Some(id))
                && ids.is_none_or(|id| seen.insert(id))
            {
                out.push(ImportedTrackStub {
                    artist: artist.to_owned(),
                    title: title.to_owned(),
                    duration_secs: arr[5].as_u64(),
                    url: None,
                });
            }
        }
        cursor = &rest[end + 1..];
        if out.len() >= 10_000 || (wanted.is_some() && !out.is_empty()) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::UserProfile;

    #[test]
    fn yandex_import_handles_escaped_titles_and_utf8_near_the_scan_limit() {
        let html = format!(
            r#"{{"title":"Track \"one\"","artists": [{{"name":"Мой артист"}}],"other":"{}"}}"#,
            "界".repeat(200),
        );
        let tracks = parse_external_playlist_html(ExternalPlatform::YandexMusic, &html);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title, "Track \"one\"");
        assert_eq!(tracks[0].artist, "Мой артист");
    }

    #[test]
    fn accepts_public_import_sources_and_rejects_host_lookalikes() {
        assert_eq!(
            detect_platform("https://music.youtube.com/playlist?list=PLabc"),
            Some(ExternalPlatform::YouTubeMusic)
        );
        assert_eq!(
            detect_platform("https://www.deezer.com/en/playlist/12345"),
            Some(ExternalPlatform::Deezer)
        );
        assert_eq!(
            detect_platform("https://example.test/open.spotify.com/playlist/123"),
            None
        );
    }

    #[test]
    fn detects_platforms_and_parses_spotify_embed() {
        assert_eq!(
            detect_platform("https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M"),
            Some(ExternalPlatform::Spotify)
        );
        assert_eq!(
            detect_platform("https://music.yandex.ru/users/test/playlists/1000"),
            Some(ExternalPlatform::YandexMusic)
        );
        assert_eq!(
            detect_platform("https://vk.com/music/playlist/123_456"),
            Some(ExternalPlatform::VkMusic)
        );

        let html = r#"<script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"state":{"data":{"entity":{"trackList":[{"title":"Resonance","subtitle":"HOME","duration":212000}]}}}}}}</script>"#;
        let stubs = parse_external_playlist_html(ExternalPlatform::Spotify, html);
        assert_eq!(stubs.len(), 1);
        assert_eq!(stubs[0].artist, "HOME");
        assert_eq!(stubs[0].title, "Resonance");
        assert_eq!(stubs[0].duration_secs, Some(212));

        // Regional Spotify path + `__NEXT_DATA__` with extra nonce attribute and different order
        let intl = "https://open.spotify.com/intl-ru/playlist/37i9dQZF1DXcBWIGoYBM5M?si=abc";
        assert_eq!(detect_platform(intl), Some(ExternalPlatform::Spotify));
        assert_eq!(
            normalize_public_playlist_url(ExternalPlatform::Spotify, intl),
            "https://open.spotify.com/embed/playlist/37i9dQZF1DXcBWIGoYBM5M?si=abc"
        );
        let alt_html = r#"<script type="application/json" nonce="xyz" id="__NEXT_DATA__">{"props":{"pageProps":{"state":{"data":{"entity":{"name":"Today’s Top Hits","trackList":[{"title":"Nightcall","subtitle":"Kavinsky,\u00a0Lovefoxxx","duration":258000}]}}}}}}</script>"#;
        let alt_stubs = parse_external_playlist_html(ExternalPlatform::Spotify, alt_html);
        assert_eq!(alt_stubs.len(), 1);
        assert_eq!(alt_stubs[0].title, "Nightcall");
        assert_eq!(alt_stubs[0].artist, "Kavinsky");
        assert_eq!(
            extract_spotify_playlist_title(alt_html).as_deref(),
            Some("Today’s Top Hits")
        );
    }

    #[test]
    fn yandex_api_targets_json_and_nested_albums_html() {
        let uuid_url = "https://music.yandex.ru/playlists/lk.58b160cf-ab09-4474-8448-ad8c8adf209f?utm_source=desktop&utm_medium=copy_link";
        assert_eq!(detect_platform(uuid_url), Some(ExternalPlatform::YandexMusic));
        assert_eq!(
            parse_yandex_playlist_target(uuid_url),
            Some(YandexPlaylistTarget::Uuid(
                "lk.58b160cf-ab09-4474-8448-ad8c8adf209f".to_string()
            ))
        );
        assert_eq!(
            parse_yandex_playlist_target("https://music.yandex.ru/users/cyril.bakakin/playlists/3"),
            Some(YandexPlaylistTarget::UserPlaylist {
                user: "cyril.bakakin".to_string(),
                kind: "3".to_string(),
            })
        );

        let api_json = r#"{
            "result": {
                "title": "Мне нравится",
                "trackCount": 2,
                "tracks": [
                    {
                        "id": 77032301,
                        "track": {
                            "title": "Когда ты улыбаешься",
                            "durationMs": 176770,
                            "artists": [{"name": "КИССКОЛД"}]
                        }
                    },
                    {
                        "id": 999,
                        "track": {
                            "title": "Second Track",
                            "durationMs": 200000,
                            "artists": [{"name": "Artist Two"}]
                        }
                    }
                ]
            }
        }"#;
        let (title, count, raw_len, stubs) = parse_yandex_api_playlist_json(api_json).unwrap();
        assert_eq!(title.as_deref(), Some("Мне нравится"));
        assert_eq!(count, Some(2));
        assert_eq!(raw_len, 2);
        assert_eq!(stubs.len(), 2);
        assert_eq!(stubs[0].artist, "КИССКОЛД");
        assert_eq!(stubs[0].title, "Когда ты улыбаешься");
        assert_eq!(stubs[0].duration_secs, Some(176));

        // Real Next.js HTML shape: nested `albums` contains `"title":"Пьяный поэт"` before `"artists"`
        let next_html = r#"{"title":"default"},"data":{"id":"77032301","title":"Когда ты улыбаешься","albums":[{"id":13624656,"title":"Пьяный поэт","genre":"ruspop"}],"albumId":13624656,"artists":[{"id":"8435038","name":"КИССКОЛД"}]}"#;
        let html_tracks = parse_external_playlist_html(ExternalPlatform::YandexMusic, next_html);
        assert_eq!(html_tracks.len(), 1);
        assert_eq!(html_tracks[0].title, "Когда ты улыбаешься");
        assert_eq!(html_tracks[0].artist, "КИССКОЛД");
    }

    #[test]
    fn youtube_watch_with_list_is_detected() {
        assert_eq!(
            detect_platform("https://music.youtube.com/watch?v=abc&list=PL12345"),
            Some(ExternalPlatform::YouTubeMusic)
        );
        assert_eq!(
            detect_platform("https://music.youtube.com/watch?v=abc"),
            None
        );
    }

    #[test]
    fn vk_shared_links_and_exact_track_matching() {
        let track = "https://vk.ru/audio-2001234567_123456789_hash";
        assert_eq!(detect_platform(track), Some(ExternalPlatform::VkMusic));
        assert_eq!(
            vk_track_ids("/audio-2001234567_123456789_hash"),
            Some((-2001234567, 123456789))
        );
        let legacy = "https://vk.com/music?section=playlists&z=audio_playlist-123_456_key";
        assert_eq!(detect_platform(legacy), Some(ExternalPlatform::VkMusic));
        assert_eq!(
            normalize_public_playlist_url(ExternalPlatform::VkMusic, legacy),
            "https://vk.com/music/playlist/-123_456_key"
        );
        assert_eq!(detect_platform("https://vk.ru.evil.test/audio-1_2"), None);
        assert_eq!(detect_platform("https://vk.ru/audio"), None);
        let html = r#"<div data-audio="[12,-1,&quot;&quot;,&quot;Other&quot;,&quot;Artist&quot;,120]"></div><div data-audio='[123456789,-2001234567,"","Track","Artist",180]'></div>"#;
        let all = parse_external_playlist_html(ExternalPlatform::VkMusic, html);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].title, "Other");
        let mut one = Vec::new();
        collect_vk_tracks(html, &mut one, Some((-2001234567, 123456789)));
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].title, "Track");
        assert_eq!(one[0].duration_secs, Some(180));
        assert!(
            parse_external_playlist_html(
                ExternalPlatform::VkMusic,
                r#"<meta property="og:title" content="VK Login">"#
            )
            .is_empty()
        );
    }

    #[test]
    fn matches_soundcloud_track_accurately() {
        let stub = ImportedTrackStub {
            artist: "HOME".to_string(),
            title: "Resonance".to_string(),
            duration_secs: Some(212),
            url: None,
        };
        let cand = vec![
            Track {
                id: 1,
                title: "Random Podcast Episode".to_string(),
                duration: 3_600_000,
                user: UserProfile {
                    username: "Other".to_string(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Track {
                id: 2,
                title: "HOME - Resonance".to_string(),
                duration: 213_000,
                user: UserProfile {
                    username: "HOME".to_string(),
                    ..Default::default()
                },
                ..Default::default()
            },
        ];
        let matched = pick_best_soundcloud_match(&stub, &cand).unwrap();
        assert_eq!(matched.id, 2);
    }
}


#[test]
fn yandex_accepts_structured_data_with_artist_first() {
    let tracks = parse_external_playlist_html(ExternalPlatform::YandexMusic, r#"<script type="application/json">{"tracks":[{"artists":[{"name":"Artist"}],"title": "Title"}]}</script>"#);
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].artist, "Artist");
}
