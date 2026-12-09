//! Список картинок для `/images` и для карточки.

use std::collections::HashSet;

use crate::kp::model::{Film, ImageItem};
use crate::plex::types::Image;

const MAX_POSTERS: usize = 20;
const MAX_BACKGROUNDS: usize = 20;

/// Заглушка Кинопоиска «нет постера».
pub fn is_stub(url: &str) -> bool {
    url.to_ascii_lowercase().contains("no-poster")
}

/// Годный адрес: только http(s) и не заглушка.
pub fn good_url(url: Option<&str>) -> Option<&str> {
    let u = url?.trim();
    let ok = u.starts_with("http://") || u.starts_with("https://");
    (ok && !is_stub(u)).then_some(u)
}

fn collect<'a>(urls: impl Iterator<Item = Option<&'a str>>, seen: &mut HashSet<String>, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    for u in urls.filter_map(good_url) {
        if out.len() >= max {
            break;
        }
        if seen.insert(u.to_string()) {
            out.push(u.to_string());
        }
    }
    out
}

fn urls(items: &[ImageItem]) -> impl Iterator<Item = Option<&str>> {
    items.iter().map(|i| i.image_url.as_deref())
}

/// `coverPoster`: posterUrl, затем постеры. `background`: coverUrl, затем обои, фан-арт, кадры. `clearLogo`: logoUrl.
pub fn movie_images(film: &Film, posters: &[ImageItem], wallpapers: &[ImageItem], fan_art: &[ImageItem], stills: &[ImageItem]) -> Vec<Image> {
    let mut seen = HashSet::new();
    let poster_urls = collect(std::iter::once(film.poster_url.as_deref()).chain(urls(posters)), &mut seen, MAX_POSTERS);
    let back = std::iter::once(film.cover_url.as_deref()).chain(urls(wallpapers)).chain(urls(fan_art)).chain(urls(stills));
    let back_urls = collect(back, &mut seen, MAX_BACKGROUNDS);
    let logo = collect(std::iter::once(film.logo_url.as_deref()), &mut seen, 1);

    let typed = |t: &'static str, v: Vec<String>| v.into_iter().map(move |url| Image { r#type: t.into(), url });
    typed("coverPoster", poster_urls).chain(typed("background", back_urls)).chain(typed("clearLogo", logo)).collect()
}
