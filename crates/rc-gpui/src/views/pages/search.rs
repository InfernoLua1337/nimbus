use crate::app::NimbusGpuiApp;
use crate::assets::icon_svg;
use crate::text_input::ActiveTextField;
use crate::theme::{GpuiPalette, rgba_u8};
use crate::views::pages::render_virtualized_track_list;
use crate::views::{
    action_pill, artwork_box, borderless_playlist_tile, clean_playlist_title, format_compact_num,
    format_time_ms, horizontal_shelf_scroll, icon_btn, shelf_scroll_arrows, sliding_pill_bar,
    unavailable_badge,
};
use gpui::{
    AnyElement, Context, FontWeight, MouseButton, SharedString, div, linear_color_stop,
    linear_gradient, prelude::*, px,
};
use rc_audio::PlaybackSnapshot;
use rc_core::{Playlist, Track, UserProfile};
use rc_ui_core::i18n::{loc, tr};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::sync::Arc;

#[derive(Default)]
struct SearchRankCache {
    query: String,
    full_only: bool,
    tracks_sig: (usize, u64, u64),
    artists_sig: (usize, u64, u64),
    tracks: Arc<Vec<Track>>,
    artists_all: Arc<Vec<UserProfile>>,
    artists_for_all: Arc<Vec<UserProfile>>,
}

thread_local! {
    static SEARCH_RANK_CACHE: RefCell<SearchRankCache> = RefCell::new(SearchRankCache::default());
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum BestSearchResult {
    Track(usize, Track),
    Playlist(Playlist),
    Artist(UserProfile),
}

fn normalize_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.chars().flat_map(|c| c.to_lowercase()) {
        let mapped = match ch {
            'ё' => 'е',
            _ => ch,
        };
        if mapped.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(mapped);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Keeps only lowercase alphanumeric characters so `"free rio 3"` matches `"FREERIO 3"`.
fn compact_alnum(s: &str) -> String {
    s.chars()
        .flat_map(|c| c.to_lowercase())
        .filter_map(|c| {
            let mapped = if c == 'ё' { 'е' } else { c };
            mapped.is_alphanumeric().then_some(mapped)
        })
        .collect()
}

fn tokenize(s: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for ch in s.chars().flat_map(|c| c.to_lowercase()) {
        let mapped = if ch == 'ё' { 'е' } else { ch };
        if mapped.is_alphanumeric() {
            cur.push(mapped);
        } else if !cur.is_empty() {
            tokens.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

/// Splits queries like `"До утра — LIL KRYSTALLL"` or `"Artist - Track"` without breaking
/// hyphenated artist names like `"Jay-Z"` or `"Alt-J"`.
fn split_query_segments(query: &str) -> (Vec<String>, bool) {
    let replaced = query
        .replace(['—', '–'], "\u{0}")
        .replace(" - ", "\u{0}");
    let parts: Vec<String> = replaced
        .split('\u{0}')
        .map(normalize_text)
        .filter(|s| !s.is_empty())
        .collect();
    let has_sep = parts.len() >= 2;
    (parts, has_sep)
}

fn has_real_avatar(u: &UserProfile) -> bool {
    u.avatar_url
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty() && !s.contains("default_avatar"))
}

fn is_empty_artist(u: &UserProfile) -> bool {
    let no_real_avatar = !has_real_avatar(u);
    (no_real_avatar && (u.track_count == 0 || u.followers_count < 25))
        || (u.track_count == 0 && u.followers_count < 10 && !u.verified)
}

fn token_overlap_ratio(needle_tokens: &[String], haystack_tokens: &[String]) -> f64 {
    if needle_tokens.is_empty() || haystack_tokens.is_empty() {
        return 0.0;
    }
    let matched = needle_tokens
        .iter()
        .filter(|nt| {
            haystack_tokens
                .iter()
                .any(|ht| ht == *nt || (nt.chars().count() >= 3 && ht.starts_with(nt.as_str())))
        })
        .count();
    matched as f64 / needle_tokens.len() as f64
}

fn artist_names_normalized(u: &UserProfile) -> (String, String) {
    let uname = normalize_text(u.display_name());
    let fname = u
        .full_name
        .as_deref()
        .map(normalize_text)
        .unwrap_or_default();
    (uname, fname)
}

fn score_artist(u: &UserProfile, query: &str) -> f64 {
    let norm_q = normalize_text(query);
    let (segments, has_sep) = split_query_segments(query);
    let (uname, fname) = artist_names_normalized(u);
    let q_tokens = tokenize(&norm_q);
    let name_tokens = tokenize(&format!("{uname} {fname}"));

    let mut score = 0.0;
    if !norm_q.is_empty() {
        if uname == norm_q || (!fname.is_empty() && fname == norm_q) {
            score += 120.0;
        } else if !has_sep && (uname.starts_with(&norm_q) || (!fname.is_empty() && fname.starts_with(&norm_q))) {
            score += 72.0;
        } else if !has_sep && (uname.contains(&norm_q) || (!fname.is_empty() && fname.contains(&norm_q))) {
            score += 48.0;
        } else if has_sep {
            if segments
                .iter()
                .any(|seg| uname == *seg || (!fname.is_empty() && fname == *seg))
            {
                score += 42.0;
            } else if segments
                .iter()
                .any(|seg| uname.contains(seg.as_str()) || (!fname.is_empty() && fname.contains(seg.as_str())))
            {
                score += 22.0;
            }
        }
        score += token_overlap_ratio(&q_tokens, &name_tokens) * if has_sep { 18.0 } else { 36.0 };
    }

    if u.verified {
        score += 24.0;
    }
    score += (u.followers_count as f64 + 1.0).ln() * 4.0;
    score += (u.track_count as f64 + 1.0).ln() * 2.5;
    if has_real_avatar(u) {
        score += 14.0;
    }
    if is_empty_artist(u) {
        score -= 1000.0;
    }
    score
}

fn score_artist_for_top(u: &UserProfile, query: &str) -> f64 {
    let norm_q = normalize_text(query);
    if norm_q.is_empty() || is_empty_artist(u) {
        return f64::NEG_INFINITY;
    }
    let cq = compact_alnum(&norm_q);
    let (_, has_sep) = split_query_segments(query);
    let (uname, fname) = artist_names_normalized(u);
    let cu = compact_alnum(&uname);
    let cf = compact_alnum(&fname);
    let q_tokens = tokenize(&norm_q);
    let name_tokens = tokenize(&format!("{uname} {fname}"));

    let exact_match = uname == norm_q
        || (!fname.is_empty() && fname == norm_q)
        || (!cq.is_empty() && (cu == cq || (!cf.is_empty() && cf == cq)));
    let prefix_match = !has_sep
        && (uname.starts_with(&norm_q)
            || (!fname.is_empty() && fname.starts_with(&norm_q))
            || (!cq.is_empty() && (cu.starts_with(&cq) || (!cf.is_empty() && cf.starts_with(&cq)))));
    let contains_match = !has_sep
        && (uname.contains(&norm_q)
            || (!fname.is_empty() && fname.contains(&norm_q))
            || (!cq.is_empty() && (cu.contains(&cq) || (!cf.is_empty() && cf.contains(&cq)))));

    let mut score = 0.0;
    if exact_match {
        score += 118.0 + 36.0;
    } else if prefix_match {
        score += 66.0 + token_overlap_ratio(&q_tokens, &name_tokens).max(0.6) * 20.0;
    } else if contains_match {
        score += 38.0 + token_overlap_ratio(&q_tokens, &name_tokens).max(0.5) * 16.0;
    } else {
        let ov = token_overlap_ratio(&q_tokens, &name_tokens);
        score += ov * 18.0;
        if ov < 0.5 {
            score -= 28.0;
        }
    }

    if u.verified {
        score += 22.0;
    }
    score += (u.followers_count as f64 + 1.0).log10() * 14.0;
    score += (u.track_count as f64 + 1.0).log10() * 4.0;
    if has_real_avatar(u) {
        score += 10.0;
    }
    score
}

fn rank_artists(artists: &[UserProfile], query: &str, hide_empty: bool) -> Vec<UserProfile> {
    let mut scored: Vec<(f64, &UserProfile)> = artists
        .iter()
        .map(|u| (score_artist(u, query), u))
        .collect();
    scored.sort_by(|(sa, ua), (sb, ub)| {
        sb.partial_cmp(sa)
            .unwrap_or(Ordering::Equal)
            .then_with(|| ub.followers_count.cmp(&ua.followers_count))
            .then_with(|| ub.track_count.cmp(&ua.track_count))
            .then_with(|| ua.id.cmp(&ub.id))
    });

    if hide_empty {
        let filtered: Vec<UserProfile> = scored
            .iter()
            .filter(|(_, u)| !is_empty_artist(u))
            .map(|(_, u)| (*u).clone())
            .collect();
        if !filtered.is_empty() {
            return filtered;
        }
        return scored.into_iter().take(3).map(|(_, u)| u.clone()).collect();
    }

    scored.into_iter().map(|(_, u)| u.clone()).collect()
}

fn score_track(track: &Track, query: &str) -> f64 {
    let norm_q = normalize_text(query);
    let cq = compact_alnum(&norm_q);
    let title = normalize_text(&track.title);
    let ct = compact_alnum(&title);
    let (artist_uname, artist_fname) = artist_names_normalized(&track.user);
    let artist_full = if artist_fname.is_empty() {
        artist_uname.clone()
    } else {
        format!("{artist_uname} {artist_fname}")
    };
    let ca = compact_alnum(&artist_full);

    let mut score = 0.0;
    if !norm_q.is_empty() {
        let (segments, has_sep) = split_query_segments(query);
        let q_tokens = tokenize(&norm_q);
        let title_tokens = tokenize(&title);
        let artist_tokens = tokenize(&artist_full);
        let combined_tokens = tokenize(&format!("{title} {artist_full}"));
        let mut compact_title_hit = false;

        if has_sep && segments.len() >= 2 {
            let mut matched_pair = false;
            for (i, a) in segments.iter().enumerate() {
                let ca_seg = compact_alnum(a);
                for (j, b) in segments.iter().enumerate() {
                    if i == j {
                        continue;
                    }
                    let cb_seg = compact_alnum(b);
                    let t_hit =
                        title.contains(a.as_str()) || (!ca_seg.is_empty() && ct.contains(&ca_seg));
                    let a_hit = artist_full.contains(b.as_str())
                        || (!cb_seg.is_empty() && ca.contains(&cb_seg));
                    if t_hit && a_hit {
                        matched_pair = true;
                        break;
                    }
                }
                if matched_pair {
                    break;
                }
            }
            if matched_pair {
                score += 95.0;
            }
            if segments
                .iter()
                .any(|seg| title == *seg || (!seg.is_empty() && ct == compact_alnum(seg)))
            {
                score += 78.0;
                compact_title_hit = true;
            } else if segments.iter().any(|seg| {
                title.starts_with(seg.as_str())
                    || (!seg.is_empty() && ct.starts_with(&compact_alnum(seg)))
            }) {
                score += 52.0;
            } else if segments.iter().any(|seg| {
                title.contains(seg.as_str())
                    || (!seg.is_empty() && ct.contains(&compact_alnum(seg)))
            }) {
                score += 36.0;
            }
            if segments.iter().any(|seg| {
                let cseg = compact_alnum(seg);
                artist_uname == *seg
                    || (!artist_fname.is_empty() && artist_fname == *seg)
                    || (!cseg.is_empty()
                        && (compact_alnum(&artist_uname) == cseg
                            || (!artist_fname.is_empty() && compact_alnum(&artist_fname) == cseg)))
            }) {
                score += 48.0;
            } else if segments.iter().any(|seg| {
                let cseg = compact_alnum(seg);
                artist_full.contains(seg.as_str()) || (!cseg.is_empty() && ca.contains(&cseg))
            }) {
                score += 24.0;
            }
        } else {
            if title == norm_q || (!cq.is_empty() && ct == cq) {
                score += 90.0;
                compact_title_hit = true;
            } else if title.starts_with(&norm_q) || (!cq.is_empty() && ct.starts_with(&cq)) {
                score += 62.0;
                compact_title_hit = true;
            } else if title.contains(&norm_q) || (!cq.is_empty() && ct.contains(&cq)) {
                score += 46.0;
                compact_title_hit = true;
            }
            if artist_uname == norm_q
                || (!artist_fname.is_empty() && artist_fname == norm_q)
                || (!cq.is_empty() && ca == cq)
            {
                score += 42.0;
            } else if artist_full.contains(&norm_q) || (!cq.is_empty() && ca.contains(&cq)) {
                score += 24.0;
            }
        }

        let t_cov = if compact_title_hit && !has_sep {
            token_overlap_ratio(&q_tokens, &title_tokens).max(1.0)
        } else {
            token_overlap_ratio(&q_tokens, &title_tokens)
        };
        let a_cov = token_overlap_ratio(&q_tokens, &artist_tokens);
        let c_cov = if compact_title_hit && !has_sep {
            token_overlap_ratio(&q_tokens, &combined_tokens).max(1.0)
        } else {
            token_overlap_ratio(&q_tokens, &combined_tokens)
        };
        score += t_cov * 44.0 + a_cov * 26.0 + c_cov * 28.0;
        if c_cov < 0.5 {
            score -= 28.0;
        }

        // Gently demote unsolicited derivative edits unless the query asked for them
        for marker in [
            "slowed",
            "reverb",
            "nightcore",
            "sped up",
            "speed up",
            "8d",
            "karaoke",
            "instrumental",
            "type beat",
            "remix",
            "cover",
        ] {
            if title.contains(marker) && !norm_q.contains(marker) {
                score -= 14.0;
            }
        }
    }

    let plays = track.playback_count.unwrap_or(0);
    let likes = track.likes_count.unwrap_or(0);
    score += (plays as f64 + 1.0).log10() * 8.5;
    score += (likes as f64 + 1.0).log10() * 5.0;
    // Penalize tiny obscure uploads so a 744-play fan upload never beats an official album/hit.
    if plays < 5_000 && likes < 150 {
        let obscurity = 1.0 - (plays as f64 / 5_000.0).clamp(0.0, 1.0);
        score -= 18.0 + obscurity * 24.0;
    }

    if track.duration_ms() >= 60_000 {
        score += 12.0;
    } else if track.duration_ms() > 0 {
        score -= 10.0;
    }
    score
}

fn score_playlist(pl: &Playlist, query: &str) -> f64 {
    let norm_q = normalize_text(query);
    let cq = compact_alnum(&norm_q);
    let title = normalize_text(clean_playlist_title(&pl.title));
    let ct = compact_alnum(&title);
    let (owner_uname, owner_fname) = artist_names_normalized(&pl.user);
    let owner_full = if owner_fname.is_empty() {
        owner_uname.clone()
    } else {
        format!("{owner_uname} {owner_fname}")
    };
    let co = compact_alnum(&owner_full);

    let mut score = 0.0;
    if !norm_q.is_empty() {
        let (segments, has_sep) = split_query_segments(query);
        let q_tokens = tokenize(&norm_q);
        let title_tokens = tokenize(&title);
        let owner_tokens = tokenize(&owner_full);
        let combined_tokens = tokenize(&format!("{title} {owner_full}"));
        let mut compact_title_hit = false;

        if has_sep && segments.len() >= 2 {
            if segments
                .iter()
                .any(|seg| title == *seg || (!seg.is_empty() && ct == compact_alnum(seg)))
            {
                score += 80.0;
                compact_title_hit = true;
            } else if segments.iter().any(|seg| {
                title.contains(seg.as_str())
                    || (!seg.is_empty() && ct.contains(&compact_alnum(seg)))
            }) {
                score += 40.0;
            }
            if segments.iter().any(|seg| {
                let cseg = compact_alnum(seg);
                owner_uname == *seg
                    || (!owner_fname.is_empty() && owner_fname == *seg)
                    || (!cseg.is_empty() && co == cseg)
            }) {
                score += 46.0;
            }
        } else {
            if title == norm_q || (!cq.is_empty() && ct == cq) {
                score += 92.0;
                compact_title_hit = true;
            } else if title.starts_with(&norm_q) || (!cq.is_empty() && ct.starts_with(&cq)) {
                score += 62.0;
                compact_title_hit = true;
            } else if title.contains(&norm_q) || (!cq.is_empty() && ct.contains(&cq)) {
                score += 46.0;
                compact_title_hit = true;
            }
            if owner_uname == norm_q
                || (!owner_fname.is_empty() && owner_fname == norm_q)
                || (!cq.is_empty() && co == cq)
            {
                score += 36.0;
            } else if owner_full.contains(&norm_q) || (!cq.is_empty() && co.contains(&cq)) {
                score += 18.0;
            }
        }

        let t_cov = if compact_title_hit && !has_sep {
            token_overlap_ratio(&q_tokens, &title_tokens).max(1.0)
        } else {
            token_overlap_ratio(&q_tokens, &title_tokens)
        };
        let o_cov = token_overlap_ratio(&q_tokens, &owner_tokens);
        let c_cov = if compact_title_hit && !has_sep {
            token_overlap_ratio(&q_tokens, &combined_tokens).max(1.0)
        } else {
            token_overlap_ratio(&q_tokens, &combined_tokens)
        };
        score += t_cov * 44.0 + o_cov * 22.0 + c_cov * 28.0;
        if c_cov < 0.5 {
            score -= 30.0;
        }
    }

    let total_plays: u64 = pl
        .tracks
        .iter()
        .map(|t| t.playback_count.unwrap_or(0))
        .sum();
    let total_likes: u64 = pl.tracks.iter().map(|t| t.likes_count.unwrap_or(0)).sum();
    score += (total_plays as f64 + 1.0).log10() * 7.5;
    score += (total_likes as f64 + 1.0).log10() * 4.5;

    let track_count = pl.track_count.max(pl.tracks.len() as u64);
    if pl.is_album {
        score += 24.0;
    }
    if track_count > 0 {
        score += (track_count as f64 + 1.0).log10() * 14.0;
    } else if total_plays == 0 && !pl.is_album {
        score -= 35.0;
    }

    score += (pl.user.followers_count as f64 + 1.0).log10() * 5.0;
    if pl.user.verified {
        score += 14.0;
    }
    if has_real_avatar(&pl.user) {
        score += 6.0;
    }
    score
}

fn rank_tracks(tracks: &[Track], query: &str) -> Vec<Track> {
    let mut indexed: Vec<(usize, f64)> = tracks
        .iter()
        .enumerate()
        .map(|(i, t)| (i, score_track(t, query)))
        .collect();
    indexed.sort_by(|(ia, sa), (ib, sb)| {
        sb.partial_cmp(sa)
            .unwrap_or(Ordering::Equal)
            .then_with(|| ia.cmp(ib))
    });
    indexed.into_iter().map(|(i, _)| tracks[i].clone()).collect()
}

pub fn pick_best_search_result(
    query: &str,
    tracks: &[Track],
    playlists: &[Playlist],
    users: &[UserProfile],
) -> Option<BestSearchResult> {
    let (_, has_sep) = split_query_segments(query);
    let mut best: Option<(f64, BestSearchResult)> = None;

    let mut consider = |score: f64, cand: BestSearchResult| {
        if score.is_finite()
            && best
                .as_ref()
                .is_none_or(|(cur, _)| score > *cur)
        {
            best = Some((score, cand));
        }
    };

    if let Some((idx, ts, t)) = tracks
        .iter()
        .enumerate()
        .map(|(idx, t)| (idx, score_track(t, query), t))
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal))
    {
        let adj = if has_sep { ts + 10.0 } else { ts };
        consider(adj, BestSearchResult::Track(idx, t.clone()));
    }

    if let Some((ps, pl)) = playlists
        .iter()
        .map(|pl| (score_playlist(pl, query), pl))
        .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal))
    {
        consider(ps, BestSearchResult::Playlist(pl.clone()));
    }

    if let Some((as_score, a)) = users
        .iter()
        .filter(|u| !is_empty_artist(u))
        .map(|u| (score_artist_for_top(u, query), u))
        .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal))
    {
        let adj = if has_sep { as_score - 12.0 } else { as_score };
        consider(adj, BestSearchResult::Artist(a.clone()));
    }

    best.map(|(_, res)| res)
}

fn verified_dot(pal: &GpuiPalette) -> AnyElement {
    div()
        .w(px(14.0))
        .h(px(14.0))
        .flex_shrink_0()
        .rounded(px(999.0))
        .bg(pal.accent)
        .flex()
        .items_center()
        .justify_center()
        .child(icon_svg("icons/check.svg").size(px(9.0)).text_color(pal.accent_fg))
        .into_any_element()
}

fn section_heading_row(
    title: &'static str,
    see_all_label: Option<String>,
    see_all_id: &'static str,
    target_tab: u8,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let mut row = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::BOLD)
                .text_color(pal.text_primary)
                .child(title),
        );

    if let Some(lbl) = see_all_label {
        row = row.child(
            div()
                .id(see_all_id)
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(999.0))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.text_secondary)
                .cursor_pointer()
                .hover(|s| s.bg(pal.surface).text_color(pal.text_primary))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.search_tab = target_tab;
                    cx.notify();
                }))
                .child(lbl),
        );
    }

    row.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn artist_card(
    app: &mut NimbusGpuiApp,
    id_prefix: &'static str,
    idx: usize,
    u: &UserProfile,
    card_w: f32,
    avatar_sz: f32,
    dim_empty: bool,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let uid = u.id;
    let empty = is_empty_artist(u);
    let av_url = if has_real_avatar(u) {
        u.avatar_hq().unwrap_or_default()
    } else {
        String::new()
    };
    let av = app.images.get_or_load(&av_url);
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    let hkey = crate::views::hover_key(id_prefix, idx);
    let ht = crate::views::hover_progress(hkey, 135.0, anim_on);
    let acc = pal.accent_rgb;
    let card_bg = if pal.is_legacy {
        crate::views::lerp_rgba(pal.card, pal.card_hover, ht)
    } else {
        crate::views::lerp_rgba(pal.glass, pal.glass_elevated, ht * 0.65)
    };
    let rim = crate::views::lerp_rgba(
        if pal.is_legacy { pal.border } else { pal.glass_rim },
        rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 112 } else { 148 }),
        ht * 0.85,
    );
    let sub_text = if empty {
        loc("No tracks yet", "Нет треков").to_string()
    } else if u.followers_count > 0 {
        format!(
            "{} {}",
            format_compact_num(u.followers_count),
            loc("followers", "подп.")
        )
    } else {
        format!(
            "{} {}",
            format_compact_num(u.track_count),
            loc("tracks", "тр.")
        )
    };
    let card_wash = linear_gradient(
        155.0,
        linear_color_stop(
            rgba_u8(
                acc[0],
                acc[1],
                acc[2],
                ((if pal.is_light { 24.0 } else { 32.0 }) + ht * 26.0) as u8,
            ),
            0.0,
        ),
        linear_color_stop(rgba_u8(acc[0], acc[1], acc[2], 0), 0.72),
    );
    let is_creator = u.verified || u.track_count > 0;
    let av_r = if is_creator { avatar_sz * 0.28 } else { avatar_sz * 0.5 };

    div()
        .id((id_prefix, idx))
        .relative()
        .overflow_hidden()
        .w(px(card_w))
        .p(px(12.0))
        .flex_shrink_0()
        .rounded(px(22.0))
        .bg(card_bg)
        .border_1()
        .border_color(rim)
        .shadow(vec![gpui::BoxShadow {
            color: rgba_u8(
                if ht > 0.2 { acc[0] } else { 0 },
                if ht > 0.2 { acc[1] } else { 0 },
                if ht > 0.2 { acc[2] } else { 0 },
                (if pal.is_light { 18.0 } else { 48.0 } + ht * 42.0) as u8,
            )
            .into(),
            offset: gpui::point(px(0.0), px(6.0 + ht * 4.0)),
            blur_radius: px(18.0 + ht * 12.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .cursor_pointer()
        .active(|s| s.opacity(0.84))
        .opacity(if dim_empty && empty { 0.56 } else { 1.0 })
        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
            crate::views::set_hover_state(hkey, *hovered);
            cx.notify();
        }))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.0))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.hub.open_artist(uid);
            cx.notify();
        }))
        .children((!pal.is_legacy).then(|| {
            div()
                .absolute()
                .inset_0()
                .rounded(px(22.0))
                .bg(card_wash)
        }))
        .child(
            div()
                .relative()
                .p(px(3.5))
                .rounded(px(av_r + 3.5))
                .bg(rgba_u8(acc[0], acc[1], acc[2], (if pal.is_light { 24.0 } else { 32.0 } + ht * 44.0) as u8))
                .border_1()
                .border_color(crate::views::lerp_rgba(
                    pal.glass_rim,
                    rgba_u8(acc[0], acc[1], acc[2], 180),
                    ht * 0.85,
                ))
                .child(artwork_box(av, avatar_sz, av_r, pal)),
        )
        .child(
            div()
                .relative()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.5))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .min_w_0()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text_primary)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .truncate()
                                .child(u.display_name().to_string()),
                        )
                        .children(if u.verified {
                            Some(verified_dot(pal))
                        } else {
                            None
                        }),
                )
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(1.5))
                        .rounded(px(999.0))
                        .bg(crate::views::lerp_rgba(
                            rgba_u8(0, 0, 0, 0),
                            pal.surface,
                            ht,
                        ))
                        .text_size(px(10.5))
                        .text_color(crate::views::lerp_rgba(
                            pal.text_muted,
                            pal.text_primary,
                            ht * 0.65,
                        ))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .truncate()
                        .child(sub_text),
                ),
        )
        .into_any_element()
}

fn render_top_result_card(
    app: &mut NimbusGpuiApp,
    best: &BestSearchResult,
    tracks_arc: &Arc<Vec<Track>>,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let sh_alpha = if pal.is_light { 18 } else { 58 };
    let hero_wash = linear_gradient(
        135.0,
        linear_color_stop(
            rgba_u8(
                pal.accent_rgb[0],
                pal.accent_rgb[1],
                pal.accent_rgb[2],
                if pal.is_light { 26 } else { 38 },
            ),
            0.0,
        ),
        linear_color_stop(rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 0), 0.78),
    );
    let play_fg = if pal.is_light {
        rgba_u8(255, 255, 255, 255)
    } else {
        rgba_u8(12, 14, 20, 255)
    };

    let card_shell = |id: &'static str| {
        div()
            .id(id)
            .relative()
            .w_full()
            .min_h(px(212.0))
            .p(px(20.0))
            .rounded(px(22.0))
            .overflow_hidden()
            .bg(if pal.is_legacy { pal.card } else { pal.glass })
            .border_1()
            .border_color(pal.glass_rim)
            .shadow(vec![
                gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, sh_alpha).into(),
                    offset: gpui::point(px(0.0), px(8.0)),
                    blur_radius: px(24.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                gpui::BoxShadow {
                    color: rgba_u8(255, 255, 255, if pal.is_light { 150 } else { 36 }).into(),
                    offset: gpui::point(px(0.0), px(1.0)),
                    blur_radius: px(1.5),
                    spread_radius: px(0.0),
                    inset: true,
                },
            ])
            .cursor_pointer()
            .active(|s| s.opacity(0.86))
            .children((!pal.is_legacy).then(|| {
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(22.0))
                    .bg(hero_wash)
            }))
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(16.0))
    };

    match best {
        BestSearchResult::Track(track_idx, tr) => {
            let idx = *track_idx;
            let unavailable = snap.is_track_unavailable(tr.id);
            let art_url = tr
                .best_artwork_url()
                .or_else(|| tr.small_artwork_url())
                .unwrap_or_default();
            let art = app.images.get_or_load(&art_url);
            let is_this = snap.current_track.as_ref().is_some_and(|c| c.id == tr.id);
            let is_playing = is_this && snap.state.is_active();
            let q_card = Arc::clone(tracks_arc);
            let q_btn = Arc::clone(tracks_arc);
            let tr_ctx = tr.clone();
            let artist_id = tr.user.id;
            let plays = tr.playback_count.unwrap_or(0);
            let meta = if plays > 0 {
                format!(
                    "{} {} · {}",
                    format_compact_num(plays),
                    loc("plays", "прослуш."),
                    format_time_ms(tr.duration_ms())
                )
            } else {
                format_time_ms(tr.duration_ms())
            };

            let mut card = card_shell("sr_top_track")
                .on_click(cx.listener(move |this, _, _, cx| {
                    if is_this {
                        this.player_toggle_play_pause();
                    } else {
                        this.player_play_queue((*q_card).clone(), idx);
                    }
                    cx.notify();
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                        this.open_track_context_menu(tr_ctx.clone(), ev.position);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap(px(12.0))
                        .child(artwork_box(art, 88.0, 16.0, pal))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .children(if unavailable {
                                    Some(unavailable_badge(pal))
                                } else {
                                    None
                                })
                                .child(
                                    div()
                                        .px(px(10.0))
                                        .py(px(4.0))
                                        .rounded(px(999.0))
                                        .bg(pal.glass_elevated)
                                        .border_1()
                                        .border_color(pal.glass_rim)
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text_primary)
                                        .child(loc("Track", "Трек")),
                                ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_end()
                        .justify_between()
                        .gap(px(14.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .w_full()
                                        .text_xl()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(if is_this { pal.accent } else { pal.text_primary })
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .truncate()
                                        .child(tr.title.clone()),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .child(crate::views::artist_name_link(
                                            "sr_top_track_artist",
                                            crate::views::hover_key_str("sr_top_track_artist"),
                                            tr.user.display_name().to_string(),
                                            artist_id,
                                            14.0,
                                            FontWeight::MEDIUM,
                                            pal.text_secondary,
                                            pal.text_primary,
                                            pal,
                                            app.hub.prefs.animations_enabled
                                                && !app.hub.prefs.performance_profile.is_lite(),
                                            cx,
                                        ))
                                        .children(if tr.user.verified {
                                            Some(verified_dot(pal))
                                        } else {
                                            None
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(pal.text_muted)
                                        .child(meta),
                                ),
                        )
                        .child(
                            div()
                                .id("sr_top_play_btn")
                                .w(px(46.0))
                                .h(px(46.0))
                                .flex_shrink_0()
                                .rounded(px(23.0))
                                .bg(if is_this { pal.accent } else { pal.text_primary })
                                .shadow(vec![gpui::BoxShadow {
                                    color: rgba_u8(0, 0, 0, 72).into(),
                                    offset: gpui::point(px(0.0), px(4.0)),
                                    blur_radius: px(14.0),
                                    spread_radius: px(0.0),
                                    inset: false,
                                }])
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.opacity(0.92))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if is_this {
                                        this.player_toggle_play_pause();
                                    } else {
                                        this.player_play_queue((*q_btn).clone(), idx);
                                    }
                                    cx.notify();
                                }))
                                .child(
                                    icon_svg(if is_playing {
                                        "icons/pause.svg"
                                    } else {
                                        "icons/play.svg"
                                    })
                                    .size(px(18.0))
                                    .text_color(if is_this { pal.accent_fg } else { play_fg }),
                                ),
                        ),
                );
            if unavailable {
                card = card.opacity(0.48);
            }
            card.into_any_element()
        }
        BestSearchResult::Playlist(pl) => {
            let pl_card = pl.clone();
            let pl_play = pl.clone();
            let art_url = pl
                .best_artwork_url()
                .or_else(|| pl.small_artwork_url())
                .unwrap_or_default();
            let art = app.images.get_or_load(&art_url);
            let owner_id = pl.user.id;
            let count = pl.track_count.max(pl.tracks.len() as u64);
            let total_plays: u64 = pl
                .tracks
                .iter()
                .map(|t| t.playback_count.unwrap_or(0))
                .sum();
            let kind_lbl = loc(pl.release_kind_en(), pl.release_kind_ru());
            let pl_ctx = pl.clone();
            let meta = if total_plays > 0 {
                format!(
                    "{} {} · {} {}",
                    count,
                    loc("tr.", "тр."),
                    format_compact_num(total_plays),
                    loc("plays", "прослуш.")
                )
            } else {
                format!("{} {}", count, loc("tracks", "тр."))
            };

            card_shell("sr_top_playlist")
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.open_playlist_context_menu(pl_ctx.clone(), ev.position);
                        cx.notify();
                    }),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.open_playlist_ref(&pl_card);
                    cx.notify();
                }))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap(px(12.0))
                        .child(artwork_box(art, 88.0, 16.0, pal))
                        .child(
                            div()
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(999.0))
                                .bg(pal.glass_elevated)
                                .border_1()
                                .border_color(pal.glass_rim)
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text_primary)
                                .child(kind_lbl),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_end()
                        .justify_between()
                        .gap(px(14.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .w_full()
                                        .text_xl()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(pal.text_primary)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .truncate()
                                        .child(clean_playlist_title(&pl.title).to_string()),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .child(crate::views::artist_name_link(
                                            "sr_top_playlist_artist",
                                            crate::views::hover_key_str("sr_top_playlist_artist"),
                                            pl.user.display_name().to_string(),
                                            owner_id,
                                            14.0,
                                            FontWeight::MEDIUM,
                                            pal.text_secondary,
                                            pal.text_primary,
                                            pal,
                                            app.hub.prefs.animations_enabled
                                                && !app.hub.prefs.performance_profile.is_lite(),
                                            cx,
                                        ))
                                        .children(if pl.user.verified {
                                            Some(verified_dot(pal))
                                        } else {
                                            None
                                        }),
                                )
                                .child(div().text_xs().text_color(pal.text_muted).child(meta)),
                        )
                        .child(
                            div()
                                .id("sr_top_playlist_play_btn")
                                .w(px(46.0))
                                .h(px(46.0))
                                .flex_shrink_0()
                                .rounded(px(23.0))
                                .bg(pal.text_primary)
                                .shadow(vec![gpui::BoxShadow {
                                    color: rgba_u8(0, 0, 0, 72).into(),
                                    offset: gpui::point(px(0.0), px(4.0)),
                                    blur_radius: px(14.0),
                                    spread_radius: px(0.0),
                                    inset: false,
                                }])
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.opacity(0.92))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if !pl_play.tracks.is_empty() {
                                        this.player_play_queue(pl_play.tracks.clone(), 0);
                                    } else {
                                        this.hub.open_playlist_ref(&pl_play);
                                    }
                                    cx.notify();
                                }))
                                .child(
                                    icon_svg("icons/play.svg")
                                        .size(px(18.0))
                                        .text_color(play_fg),
                                ),
                        ),
                )
                .into_any_element()
        }
        BestSearchResult::Artist(u) => {
            let uid = u.id;
            let av_url = if has_real_avatar(u) {
                u.avatar_hq().unwrap_or_default()
            } else {
                String::new()
            };
            let av = app.images.get_or_load(&av_url);
            let meta = format!(
                "{} {} · {} {}",
                format_compact_num(u.followers_count),
                loc("followers", "подп."),
                format_compact_num(u.track_count),
                loc("tracks", "тр.")
            );

            card_shell("sr_top_artist")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.open_artist(uid);
                    cx.notify();
                }))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap(px(12.0))
                        .child(artwork_box(av, 88.0, 44.0, pal))
                        .child(
                            div()
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(999.0))
                                .bg(pal.glass_elevated)
                                .border_1()
                                .border_color(pal.glass_rim)
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text_primary)
                                .child(loc("Artist", "Артист")),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_end()
                        .justify_between()
                        .gap(px(14.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.0))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .text_xl()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(pal.text_primary)
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .truncate()
                                                .child(u.display_name().to_string()),
                                        )
                                        .children(if u.verified {
                                            Some(verified_dot(pal))
                                        } else {
                                            None
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(pal.text_secondary)
                                        .child(meta),
                                ),
                        )
                        .child(
                            div()
                                .id("sr_top_artist_open")
                                .w(px(46.0))
                                .h(px(46.0))
                                .flex_shrink_0()
                                .rounded(px(23.0))
                                .bg(pal.text_primary)
                                .shadow(vec![gpui::BoxShadow {
                                    color: rgba_u8(0, 0, 0, 72).into(),
                                    offset: gpui::point(px(0.0), px(4.0)),
                                    blur_radius: px(14.0),
                                    spread_radius: px(0.0),
                                    inset: false,
                                }])
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.hub.open_artist(uid);
                                    cx.notify();
                                }))
                                .child(
                                    icon_svg("icons/forward.svg")
                                        .size(px(18.0))
                                        .text_color(play_fg),
                                ),
                        ),
                )
                .into_any_element()
        }
    }
}

fn render_compact_track_row(
    app: &mut NimbusGpuiApp,
    idx: usize,
    tr: &Track,
    tracks_arc: &Arc<Vec<Track>>,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let this_playing = snap.current_track.as_ref().is_some_and(|c| c.id == tr.id);
    let is_active = snap.state.is_active();
    let unavailable = snap.is_track_unavailable(tr.id);
    let liked = app.hub.liked_ids.contains(&tr.id);
    let art = app
        .images
        .get_or_load(tr.small_artwork_url().as_deref().unwrap_or(""));
    let q_play = Arc::clone(tracks_arc);
    let tr_like = tr.clone();
    let tr_queue = tr.clone();
    let tr_ctx = tr.clone();
    let artist_id = tr.user.id;
    let transp = rgba_u8(0, 0, 0, 0);
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    let row_hkey = crate::views::hover_key("sr_top_row_hov", idx);
    let ht = crate::views::hover_progress(row_hkey, 130.0, anim_on);
    let acc = pal.accent_rgb;
    let base_bg = if pal.is_legacy { pal.card } else { pal.glass };
    let hov_bg = if pal.is_legacy { pal.card_hover } else { pal.glass_elevated };
    let active_row_bg = rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 38 } else { 46 });
    let row_bg = if this_playing {
        crate::views::lerp_rgba(active_row_bg, rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 50 } else { 60 }), ht)
    } else {
        crate::views::lerp_rgba(base_bg, hov_bg, ht * 0.65)
    };
    let row_rim = if this_playing {
        rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 92 } else { 112 })
    } else {
        crate::views::lerp_rgba(
            if pal.is_legacy { pal.border } else { pal.glass_rim },
            rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 68 } else { 88 }),
            ht * 0.7,
        )
    };

    let mut row = div()
        .id(("sr_top_row", idx * 6))
        .w_full()
        .h(px(58.0))
        .px(px(11.0))
        .rounded(px(14.0))
        .bg(row_bg)
        .border_1()
        .border_color(row_rim)
        .shadow(vec![gpui::BoxShadow {
            color: rgba_u8(0, 0, 0, if pal.is_light { 12 } else { 36 }).into(),
            offset: gpui::point(px(0.0), px(2.0 + ht * 2.0)),
            blur_radius: px(10.0 + ht * 6.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .cursor_pointer()
        .active(|s| s.opacity(0.80))
        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
            crate::views::set_hover_state(row_hkey, *hovered);
            cx.notify();
        }))
        .on_click(cx.listener(move |this, _, _, cx| {
            if this_playing {
                this.player_toggle_play_pause();
            } else {
                this.player_play_queue((*q_play).clone(), idx);
            }
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                this.open_track_context_menu(tr_ctx.clone(), ev.position);
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .relative()
                        .w(px(44.0))
                        .h(px(44.0))
                        .flex_shrink_0()
                        .child(artwork_box(art, 44.0, 10.0, pal))
                        .children(if this_playing {
                            Some(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .rounded(px(10.0))
                                    .bg(rgba_u8(10, 12, 18, 128))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        icon_svg(if is_active {
                                            "icons/wave.svg"
                                        } else {
                                            "icons/play.svg"
                                        })
                                        .size(px(16.0))
                                        .text_color(pal.accent),
                                    ),
                            )
                        } else {
                            None
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_sm()
                                        .font_weight(if this_playing {
                                            FontWeight::BOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(if this_playing {
                                            pal.accent
                                        } else {
                                            pal.text_primary
                                        })
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .truncate()
                                        .child(tr.title.clone()),
                                )
                                .children(if unavailable {
                                    Some(unavailable_badge(pal))
                                } else {
                                    None
                                }),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .child(crate::views::artist_name_link(
                                    ("sr_top_row", idx * 6 + 2),
                                    crate::views::hover_key("sr_top_art", idx),
                                    tr.user.display_name().to_string(),
                                    artist_id,
                                    12.0,
                                    FontWeight::NORMAL,
                                    pal.text_secondary,
                                    pal.text_primary,
                                    pal,
                                    app.hub.prefs.animations_enabled
                                        && !app.hub.prefs.performance_profile.is_lite(),
                                    cx,
                                )),
                        ),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(
                    icon_btn(
                        ("sr_top_row", idx * 6 + 3),
                        if liked {
                            "icons/heart_filled.svg"
                        } else {
                            "icons/heart.svg"
                        },
                        28.0,
                        15.0,
                        if liked { pal.heart_red } else { pal.text_muted },
                        transp,
                        pal.surface_hover,
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.trigger_like(&tr_like);
                        cx.notify();
                    })),
                )
                .child(
                    icon_btn(
                        ("sr_top_row", idx * 6 + 4),
                        "icons/queue.svg",
                        28.0,
                        14.0,
                        pal.text_muted,
                        transp,
                        pal.surface_hover,
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.player_enqueue_next(tr_queue.clone());
                        this.hub
                            .push_toast(loc("Queued next", "Будет играть следующим"));
                        cx.notify();
                    })),
                )
                .child(
                    div()
                        .w(px(40.0))
                        .text_right()
                        .text_xs()
                        .text_color(pal.text_muted)
                        .child(format_time_ms(tr.duration_ms())),
                ),
        );
    if unavailable {
        row = row.opacity(0.48);
    }
    row.into_any_element()
}

pub fn render_search(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let query_trimmed = app.hub.search_query.trim().to_string();
    let has_query = !query_trimmed.is_empty();
    let loading = app.hub.loading_search;
    let full_only = app.search_full_only;

    let raw_tracks = &app.hub.search_results.tracks;
    let raw_artists = &app.hub.search_results.artists;
    let tracks_sig = (
        raw_tracks.len(),
        raw_tracks.first().map_or(0, |t| t.id),
        raw_tracks.last().map_or(0, |t| t.id),
    );
    let artists_sig = (
        raw_artists.len(),
        raw_artists.first().map_or(0, |u| u.id),
        raw_artists.last().map_or(0, |u| u.id),
    );
    let (tracks, artists_all_ranked, artists_filtered_for_all) =
        SEARCH_RANK_CACHE.with(|cell| {
            let mut c = cell.borrow_mut();
            if c.query == query_trimmed
                && c.full_only == full_only
                && c.tracks_sig == tracks_sig
                && c.artists_sig == artists_sig
            {
                return (
                    Arc::clone(&c.tracks),
                    Arc::clone(&c.artists_all),
                    Arc::clone(&c.artists_for_all),
                );
            }
            let tracks_filtered: Vec<Track> = raw_tracks
                .iter()
                .filter(|t| !full_only || t.duration_ms() >= 60_000)
                .cloned()
                .collect();
            let tracks_arc = Arc::new(rank_tracks(&tracks_filtered, &query_trimmed));
            let all_artists_empty =
                !raw_artists.is_empty() && raw_artists.iter().all(is_empty_artist);
            let artists_all = Arc::new(rank_artists(raw_artists, &query_trimmed, false));
            let artists_for_all = if all_artists_empty && !tracks_arc.is_empty() {
                Arc::new(Vec::new())
            } else {
                Arc::new(rank_artists(raw_artists, &query_trimmed, true))
            };
            c.query.clone_from(&query_trimmed);
            c.full_only = full_only;
            c.tracks_sig = tracks_sig;
            c.artists_sig = artists_sig;
            c.tracks = Arc::clone(&tracks_arc);
            c.artists_all = Arc::clone(&artists_all);
            c.artists_for_all = Arc::clone(&artists_for_all);
            (tracks_arc, artists_all, artists_for_all)
        });
    let playlists = app.hub.search_results.playlists.clone();
    let recent = app.hub.recent_searches.clone();
    let search_focused = app.active_field == ActiveTextField::Search;

    let tab_labels = [
        SharedString::from(loc("All", "Всё")),
        SharedString::from(format!("{} ({})", loc("Tracks", "Треки"), tracks.len())),
        SharedString::from(format!(
            "{} ({})",
            loc("Artists", "Артисты"),
            artists_all_ranked.len()
        )),
        SharedString::from(format!(
            "{} ({})",
            loc("Playlists", "Плейлисты"),
            playlists.len()
        )),
    ];
    let cur_tab = app.search_tab.min(3);
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    let search_anim_key = {
        let mut h: u64 = (cur_tab as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        for b in query_trimmed.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^ (tracks.len() as u64)
    };
    let sr_t = crate::views::tab_transition_progress("search_results_anim", search_anim_key, anim_on);
    let sr_slide = (1.0 - sr_t) * 12.0;
    let sr_op = 0.25 + 0.75 * sr_t;
    let tab_bar = sliding_pill_bar(
        app,
        "search_tabs_seg",
        &tab_labels,
        Some(cur_tab as usize),
        12.0,
        5.0,
        pal.glass,
        pal.glass_elevated,
        pal,
        true,
        cx,
        |this, idx, cx| {
            this.search_tab = idx as u8;
            cx.notify();
        },
    );

    let header_title = if has_query {
        format!("{} · «{}»", tr("nav.search"), query_trimmed)
    } else {
        tr("nav.search").to_string()
    };

    let edit_hint = div()
        .id("search_edit_hint")
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(999.0))
        .bg(if search_focused {
            pal.accent_soft
        } else {
            pal.glass
        })
        .border_1()
        .border_color(if search_focused {
            pal.accent
        } else {
            pal.glass_rim
        })
        .cursor_pointer()
        .hover(|s| s.bg(pal.glass_elevated))
        .flex()
        .items_center()
        .gap(px(8.0))
        .flex_shrink_0()
        .on_click(cx.listener(|this, _, _, cx| {
            this.focus_text_field(ActiveTextField::Search);
            cx.notify();
        }))
        .child(
            icon_svg("icons/search.svg")
                .size(px(13.0))
                .text_color(if search_focused {
                    pal.accent
                } else {
                    pal.text_secondary
                }),
        )
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.text_primary)
                .child(loc("Edit query", "Изменить запрос")),
        )
        .child(
            div()
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(6.0))
                .bg(pal.surface)
                .text_xs()
                .text_color(pal.text_muted)
                .child("Ctrl+F"),
        );

    let mut root = div()
        .size_full()
        .px(px(28.0))
        .pt(px(78.0))
        .pb(px(10.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(14.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .min_w_0()
                                .text_2xl()
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text_primary)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .truncate()
                                .child(header_title),
                        )
                        .children(if loading {
                            Some(
                                div()
                                    .flex_shrink_0()
                                    .px(px(9.0))
                                    .py(px(3.0))
                                    .rounded(px(999.0))
                                    .bg(pal.accent_soft)
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent)
                                    .child(loc("Searching…", "Ищем…")),
                            )
                        } else {
                            None
                        }),
                )
                .child(edit_hint),
        );

    let no_results =
        tracks.is_empty() && artists_all_ranked.is_empty() && playlists.is_empty();

    if !no_results || has_query {
        root = root.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(tab_bar)
                .child(
                    action_pill(
                        "search_full_toggle",
                        if full_only {
                            loc("Full tracks only (>1m): ON", "Только полные (>1м): ВКЛ")
                        } else {
                            loc("Full tracks only (>1m)", "Только полные (>1м)")
                        },
                        if full_only {
                            pal.accent_soft
                        } else {
                            pal.glass
                        },
                        if full_only {
                            pal.text_primary
                        } else {
                            pal.text_secondary
                        },
                        pal,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.search_full_only = !this.search_full_only;
                        cx.notify();
                    })),
                ),
        );
    }

    if no_results {
        let mut empty_col = div()
            .flex_1()
            .w_full()
            .pb(px(132.0))
            .flex()
            .flex_col()
            .gap(px(18.0));

        if !has_query {
            let prompt_card = div()
                .w_full()
                .max_w(px(560.0))
                .p(px(24.0))
                .rounded(px(22.0))
                .bg(pal.glass)
                .border_1()
                .border_color(pal.glass_rim)
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(
                    div()
                        .w(px(40.0))
                        .h(px(40.0))
                        .rounded(px(20.0))
                        .bg(pal.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            icon_svg("icons/search.svg")
                                .size(px(18.0))
                                .text_color(pal.accent),
                        ),
                )
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text_primary)
                        .child(loc(
                            "Start typing in the top search bar",
                            "Начни вводить запрос в строке сверху",
                        )),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(pal.text_secondary)
                        .child(loc(
                            "Press Ctrl+F to find tracks, artists, or playlists in SoundCloud.",
                            "Нажми Ctrl+F, чтобы найти треки, артистов или плейлисты.",
                        )),
                )
                .child(
                    div().pt(px(2.0)).flex().child(
                        action_pill(
                            "search_empty_focus",
                            loc("Focus search · Ctrl+F", "Перейти к поиску · Ctrl+F"),
                            pal.pill_active_bg,
                            pal.pill_active_fg,
                            pal,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.focus_text_field(ActiveTextField::Search);
                            cx.notify();
                        })),
                    ),
                );
            empty_col = empty_col.child(prompt_card);
        } else if !loading {
            let msg = if full_only && !app.hub.search_results.tracks.is_empty() {
                loc(
                    "All found tracks are shorter than 1 minute. Turn off the full-tracks filter to view them.",
                    "Все найденные треки короче минуты. Выключи фильтр полных треков, чтобы увидеть их.",
                )
            } else {
                loc(
                    "Nothing matched this query. Try a shorter title or artist name.",
                    "По этому запросу ничего не нашлось. Попробуй сократить название или имя артиста.",
                )
            };
            let not_found = div()
                .w_full()
                .max_w(px(560.0))
                .p(px(22.0))
                .rounded(px(22.0))
                .bg(pal.glass)
                .border_1()
                .border_color(pal.glass_rim)
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text_primary)
                        .child(loc("No results found", "Ничего не найдено")),
                )
                .child(div().text_sm().text_color(pal.text_secondary).child(msg));

            let mut actions = div().pt(px(4.0)).flex().flex_wrap().gap(px(8.0)).child(
                action_pill(
                    "search_retry_focus",
                    loc("Edit query", "Изменить запрос"),
                    pal.pill_active_bg,
                    pal.pill_active_fg,
                    pal,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.focus_text_field(ActiveTextField::Search);
                    cx.notify();
                })),
            );
            if full_only && !app.hub.search_results.tracks.is_empty() {
                actions = actions.child(
                    action_pill(
                        "search_clear_full_filter",
                        loc("Show all lengths", "Показать все треки"),
                        pal.surface,
                        pal.text_primary,
                        pal,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.search_full_only = false;
                        cx.notify();
                    })),
                );
            }
            empty_col = empty_col.child(not_found.child(actions));
        }

        if !recent.is_empty() {
            let mut rrow = div().flex().flex_wrap().gap(px(8.0));
            for (i, q) in recent.into_iter().enumerate() {
                let q_click = q.clone();
                rrow = rrow.child(
                    action_pill(("recent_q", i), q, pal.glass, pal.text_primary, pal).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.hub.search_query = q_click.clone();
                            this.hub.submit_search();
                            cx.notify();
                        }),
                    ),
                );
            }
            empty_col = empty_col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text_secondary)
                            .child(loc("Recent searches", "Недавние запросы")),
                    )
                    .child(rrow),
            );
        }

        return root.child(empty_col).into_any_element();
    }

    match cur_tab {
        0 => {
            let best = pick_best_search_result(
                &query_trimmed,
                &tracks,
                &playlists,
                &artists_filtered_for_all,
            );
            let scroll_h = app.smooth_scroll.handle("search_all_scroll");
            let mut all_body = div()
                .id("search_all_scroll")
                .track_scroll(&scroll_h)
                .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                    let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
                    this.smooth_scroll.push_wheel_y("search_all_scroll", dy, None);
                    cx.stop_propagation();
                    cx.notify();
                }))
                .flex_1()
                .w_full()
                .min_w_0()
                .overflow_y_scroll()
                .overflow_x_hidden()
                .pb(px(132.0))
                .flex()
                .flex_col()
                .gap(px(24.0));

            let is_wide = app.viewport_size[0].max(960.0) >= 920.0;
            if best.is_some() || !tracks.is_empty() {
                let mut hero_row = if is_wide {
                    div().w_full().flex().flex_row().items_start().gap(px(18.0))
                } else {
                    div().w_full().flex().flex_col().gap(px(18.0))
                };

                if let Some(ref top) = best {
                    let hero_w = ((app.viewport_size[0].max(960.0) - 80.0) * 0.39).clamp(300.0, 440.0);
                    let left_col = if is_wide && !tracks.is_empty() {
                        div().w(px(hero_w)).flex_shrink_0()
                    } else {
                        div().w_full()
                    };
                    let card_el = render_top_result_card(app, top, &tracks, snap, pal, cx);
                    hero_row = hero_row.child(
                        left_col
                            .min_w(px(300.0))
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .child(section_heading_row(
                                loc("Top result", "Лучший результат"),
                                None,
                                "sr_all_top_hdr",
                                0,
                                pal,
                                cx,
                            ))
                            .child(card_el),
                    );
                }

                if !tracks.is_empty() {
                    let mut list_col = div().w_full().flex().flex_col().gap(px(6.0));
                    for (idx, tr) in tracks.iter().take(4).enumerate() {
                        list_col = list_col.child(render_compact_track_row(
                            app, idx, tr, &tracks, snap, pal, cx,
                        ));
                    }
                    let right_wrap = if is_wide {
                        div().flex_1().min_w(px(340.0))
                    } else {
                        div().w_full()
                    };
                    hero_row = hero_row.child(
                        right_wrap
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .child(section_heading_row(
                                loc("Tracks", "Треки"),
                                Some(format!("{} ({})", loc("All", "Все"), tracks.len())),
                                "sr_all_tracks_btn",
                                1,
                                pal,
                                cx,
                            ))
                            .child(list_col),
                    );
                }

                all_body = all_body.child(hero_row);
            }

            if !artists_filtered_for_all.is_empty() {
                let mut tiles = Vec::new();
                for (i, u) in artists_filtered_for_all.iter().take(14).enumerate() {
                    tiles.push(artist_card(
                        app,
                        "sr_artist",
                        i,
                        u,
                        126.0,
                        88.0,
                        false,
                        pal,
                        cx,
                    ));
                }
                let arow = horizontal_shelf_scroll(
                    app,
                    "search_artists_h",
                    "search_artists_h",
                    12.0,
                    4.0,
                    cx,
                    tiles,
                );
                all_body = all_body.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.0))
                                .child(
                                    div().flex_1().min_w_0().child(section_heading_row(
                                        loc("Artists", "Артисты"),
                                        Some(format!(
                                            "{} ({})",
                                            loc("All", "Все"),
                                            artists_all_ranked.len()
                                        )),
                                        "sr_all_artists_btn",
                                        2,
                                        pal,
                                        cx,
                                    )),
                                )
                                .child(shelf_scroll_arrows(
                                    "search_artists_h",
                                    "sr_art_arr",
                                    0,
                                    pal,
                                    cx,
                                )),
                        )
                        .child(arow),
                );
            }

            if !playlists.is_empty() {
                let mut tiles = Vec::new();
                for (i, pl) in playlists.iter().take(12).enumerate() {
                    let sub = format!(
                        "{} · {} {}",
                        pl.user.display_name(),
                        pl.track_count,
                        loc("tr.", "тр.")
                    );
                    tiles.push(borderless_playlist_tile(
                        app, "sr_pl", i, pl, sub, 148.0, pal, cx,
                    ));
                }
                let prow = horizontal_shelf_scroll(
                    app,
                    "search_pls_h",
                    "search_pls_h",
                    16.0,
                    4.0,
                    cx,
                    tiles,
                );
                all_body = all_body.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.0))
                                .child(
                                    div().flex_1().min_w_0().child(section_heading_row(
                                        loc("Playlists", "Плейлисты"),
                                        Some(format!("{} ({})", loc("All", "Все"), playlists.len())),
                                        "sr_all_pls_btn",
                                        3,
                                        pal,
                                        cx,
                                    )),
                                )
                                .child(shelf_scroll_arrows(
                                    "search_pls_h",
                                    "sr_pl_arr",
                                    0,
                                    pal,
                                    cx,
                                )),
                        )
                        .child(prow),
                );
            }

            root = root.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pt(px(sr_slide))
                    .opacity(sr_op)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(all_body),
            );
        }
        1 => {
            let list_el = render_virtualized_track_list(
                app,
                "search_vlist",
                tracks,
                None,
                false,
                snap,
                *pal,
                cx,
            );
            root = root.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pt(px(sr_slide))
                    .opacity(sr_op)
                    .overflow_hidden()
                    .child(list_el),
            );
        }
        2 => {
            let scroll_h = app.smooth_scroll.handle("search_artists_scroll");
            let mut grid = div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_start()
                .content_start()
                .gap(px(14.0));
            for (i, u) in artists_all_ranked.iter().enumerate() {
                grid = grid.child(artist_card(
                    app,
                    "sr_artist_grid",
                    i,
                    u,
                    142.0,
                    96.0,
                    true,
                    pal,
                    cx,
                ));
            }
            let body = div()
                .id("search_artists_scroll")
                .track_scroll(&scroll_h)
                .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                    let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
                    this.smooth_scroll
                        .push_wheel_y("search_artists_scroll", dy, None);
                    cx.stop_propagation();
                    cx.notify();
                }))
                .flex_1()
                .w_full()
                .min_w_0()
                .overflow_y_scroll()
                .overflow_x_hidden()
                .pb(px(132.0))
                .pt(px(sr_slide))
                .opacity(sr_op)
                .child(grid);
            root = root.child(body);
        }
        _ => {
            let scroll_h = app.smooth_scroll.handle("search_pls_scroll");
            let mut grid = div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_start()
                .content_start()
                .gap(px(18.0));
            for (i, pl) in playlists.iter().enumerate() {
                let sub = format!(
                    "{} · {} {}",
                    pl.user.display_name(),
                    pl.track_count,
                    loc("tr.", "тр.")
                );
                grid = grid.child(borderless_playlist_tile(
                    app,
                    "sr_pl_grid",
                    i,
                    pl,
                    sub,
                    160.0,
                    pal,
                    cx,
                ));
            }
            let body = div()
                .id("search_pls_scroll")
                .track_scroll(&scroll_h)
                .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                    let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
                    this.smooth_scroll.push_wheel_y("search_pls_scroll", dy, None);
                    cx.stop_propagation();
                    cx.notify();
                }))
                .flex_1()
                .w_full()
                .min_w_0()
                .overflow_y_scroll()
                .overflow_x_hidden()
                .pb(px(132.0))
                .pt(px(sr_slide))
                .opacity(sr_op)
                .child(grid);
            root = root.child(body);
        }
    }

    root.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_artist(
        id: u64,
        username: &str,
        avatar: Option<&str>,
        followers: u64,
        tracks: u64,
        verified: bool,
    ) -> UserProfile {
        UserProfile {
            id,
            username: username.to_string(),
            avatar_url: avatar.map(|s| s.to_string()),
            followers_count: followers,
            track_count: tracks,
            verified,
            ..Default::default()
        }
    }

    fn mk_track(
        id: u64,
        title: &str,
        artist: UserProfile,
        duration_ms: u64,
        plays: u64,
        likes: u64,
    ) -> Track {
        Track {
            id,
            title: title.to_string(),
            user: artist,
            duration: duration_ms,
            playback_count: Some(plays),
            likes_count: Some(likes),
            ..Default::default()
        }
    }

    #[test]
    fn is_empty_artist_filters_stub_accounts_and_keeps_real() {
        let stub_default_avatar = mk_artist(
            1,
            "user-928374",
            Some("https://a1.sndcdn.com/images/default_avatar_large.png"),
            4,
            0,
            false,
        );
        let stub_no_avatar_few_followers = mk_artist(2, "empty_fan", None, 12, 3, false);
        let stub_no_tracks = mk_artist(
            3,
            "lurker",
            Some("https://i1.sndcdn.com/avatars-real-large.jpg"),
            3,
            0,
            false,
        );
        let real_artist = mk_artist(
            4,
            "LIL KRYSTALLL",
            Some("https://i1.sndcdn.com/avatars-krystalll-large.jpg"),
            180_000,
            64,
            true,
        );
        let small_active_artist = mk_artist(
            5,
            "Indie Producer",
            Some("https://i1.sndcdn.com/avatars-indie-large.jpg"),
            45,
            12,
            false,
        );

        assert!(is_empty_artist(&stub_default_avatar));
        assert!(is_empty_artist(&stub_no_avatar_few_followers));
        assert!(is_empty_artist(&stub_no_tracks));
        assert!(!is_empty_artist(&real_artist));
        assert!(!is_empty_artist(&small_active_artist));
    }

    #[test]
    fn rank_artists_prioritizes_real_and_hides_empty_when_requested() {
        let empty_exact = mk_artist(
            1,
            "LIL KRYSTALLL",
            Some("https://a1.sndcdn.com/images/default_avatar_large.png"),
            0,
            0,
            false,
        );
        let empty_other = mk_artist(2, "lil fan", None, 2, 0, false);
        let real_popular = mk_artist(
            3,
            "LIL KRYSTALLL",
            Some("https://i1.sndcdn.com/avatars-official-large.jpg"),
            220_000,
            70,
            true,
        );
        let real_smaller = mk_artist(
            4,
            "Lil Krystalll Archive",
            Some("https://i1.sndcdn.com/avatars-arch-large.jpg"),
            1_400,
            28,
            false,
        );
        let pool = vec![empty_exact, empty_other, real_smaller, real_popular];

        let hidden = rank_artists(&pool, "LIL KRYSTALLL", true);
        assert_eq!(hidden.len(), 2);
        assert_eq!(hidden[0].id, 3);
        assert_eq!(hidden[1].id, 4);

        let all = rank_artists(&pool, "LIL KRYSTALLL", false);
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].id, 3);
        assert_eq!(all[1].id, 4);
        assert!(is_empty_artist(&all[2]));
        assert!(is_empty_artist(&all[3]));
    }

    fn mk_playlist(
        id: u64,
        title: &str,
        owner: UserProfile,
        is_album: bool,
        track_count: u64,
        tracks: Vec<Track>,
    ) -> Playlist {
        Playlist {
            id,
            title: title.to_string(),
            user: owner,
            is_album,
            track_count,
            tracks,
            ..Default::default()
        }
    }

    #[test]
    fn compact_normalization_matches_spaced_and_unspaced_queries() {
        assert_eq!(compact_alnum("free rio 3"), "freerio3");
        assert_eq!(compact_alnum("FREERIO 3"), "freerio3");
        assert_eq!(compact_alnum("Free-Rio, 3!"), "freerio3");
        assert_eq!(compact_alnum("Ёжик в тумане"), "ежиквтумане");
    }

    #[test]
    fn free_rio_3_picks_freerio_3_album_over_obscure_track() {
        let og_buda = mk_artist(
            50,
            "OG Buda",
            Some("https://i1.sndcdn.com/avatars-ogbuda-large.jpg"),
            320_000,
            180,
            true,
        );
        let fan_uploader = mk_artist(
            51,
            "random_reup",
            Some("https://i1.sndcdn.com/avatars-rand-large.jpg"),
            18,
            2,
            false,
        );
        let obscure_track = mk_track(500, "free rio 3", fan_uploader, 152_000, 744, 12);
        let album_stub = mk_playlist(900, "FREERIO 3", og_buda.clone(), true, 16, Vec::new());

        let best_stub = pick_best_search_result(
            "free rio 3",
            std::slice::from_ref(&obscure_track),
            &[album_stub],
            std::slice::from_ref(&og_buda),
        )
        .expect("should pick a best result");
        match best_stub {
            BestSearchResult::Playlist(pl) => {
                assert_eq!(pl.id, 900);
                assert_eq!(pl.title, "FREERIO 3");
            }
            other => panic!("expected FREERIO 3 album, got {other:?}"),
        }

        let album_with_tracks = mk_playlist(
            901,
            "FREERIO 3",
            og_buda.clone(),
            true,
            16,
            vec![mk_track(501, "Intro", og_buda.clone(), 140_000, 1_400_000, 62_000)],
        );
        let best_full = pick_best_search_result(
            "free rio 3",
            &[obscure_track],
            &[album_with_tracks],
            &[og_buda],
        )
        .expect("should pick a best result");
        assert!(matches!(best_full, BestSearchResult::Playlist(pl) if pl.id == 901));
    }

    #[test]
    fn pick_best_result_chooses_popular_matching_track_over_artist_and_reuploads() {
        let real_artist = mk_artist(
            10,
            "LIL KRYSTALLL",
            Some("https://i1.sndcdn.com/avatars-official-large.jpg"),
            250_000,
            60,
            true,
        );
        let random_reuploader = mk_artist(
            11,
            "night_edits",
            Some("https://i1.sndcdn.com/avatars-edit-large.jpg"),
            120,
            5,
            false,
        );
        let snippet_track = mk_track(100, "До утра", real_artist.clone(), 28_000, 1_200, 50);
        let slowed_edit = mk_track(
            101,
            "До утра (slowed + reverb)",
            random_reuploader,
            190_000,
            800,
            40,
        );
        let target_track = mk_track(102, "До утра", real_artist.clone(), 174_000, 950_000, 42_000);

        let tracks = vec![snippet_track, slowed_edit, target_track];
        let artists = vec![real_artist];

        let best = pick_best_search_result("До утра — LIL KRYSTALLL", &tracks, &[], &artists)
            .expect("should pick a top result");
        match best {
            BestSearchResult::Track(idx, tr) => {
                assert_eq!(idx, 2);
                assert_eq!(tr.id, 102);
                assert_eq!(tr.title, "До утра");
            }
            other => panic!("expected Track top result, got {other:?}"),
        }
    }

    #[test]
    fn popular_artist_wins_for_artist_query() {
        let real_artist = mk_artist(
            10,
            "LIL KRYSTALLL",
            Some("https://i1.sndcdn.com/avatars-official-large.jpg"),
            250_000,
            60,
            true,
        );
        let track = mk_track(102, "До утра", real_artist.clone(), 174_000, 950_000, 42_000);
        let best = pick_best_search_result("LIL KRYSTALLL", &[track], &[], &[real_artist])
            .expect("should pick artist");
        assert!(matches!(best, BestSearchResult::Artist(a) if a.id == 10));
    }
}
