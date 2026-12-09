//! JSON для Plex: контейнер ответа и элемент метаданных.

use serde::Serialize;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaContainer {
    pub offset: u32,
    pub total_size: u32,
    pub identifier: String,
    pub size: u32,
    #[serde(rename = "Metadata", skip_serializing_if = "Vec::is_empty")]
    pub metadata: Vec<Metadata>,
    #[serde(rename = "Image", skip_serializing_if = "Vec::is_empty")]
    pub image: Vec<Image>,
}

/// Ответ целиком: `{"MediaContainer": …}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MediaContainerWrap {
    #[serde(rename = "MediaContainer")]
    pub media_container: MediaContainer,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Metadata {
    #[serde(rename = "type")]
    pub kind: String,
    pub rating_key: String,
    pub key: String,
    pub guid: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub originally_available_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tagline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_rating: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub art: Option<String>,
    #[serde(rename = "Image", skip_serializing_if = "Vec::is_empty")]
    pub image: Vec<Image>,
    #[serde(rename = "Genre", skip_serializing_if = "Vec::is_empty")]
    pub genre: Vec<Tag>,
    #[serde(rename = "Country", skip_serializing_if = "Vec::is_empty")]
    pub country: Vec<Tag>,
    #[serde(rename = "Role", skip_serializing_if = "Vec::is_empty")]
    pub role: Vec<Person>,
    #[serde(rename = "Director", skip_serializing_if = "Vec::is_empty")]
    pub director: Vec<Person>,
    #[serde(rename = "Writer", skip_serializing_if = "Vec::is_empty")]
    pub writer: Vec<Person>,
    #[serde(rename = "Producer", skip_serializing_if = "Vec::is_empty")]
    pub producer: Vec<Person>,
    #[serde(rename = "Rating", skip_serializing_if = "Vec::is_empty")]
    pub rating: Vec<Rating>,
    #[serde(rename = "Guid", skip_serializing_if = "Vec::is_empty")]
    pub guids: Vec<GuidRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_index: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_rating_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_guid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_thumb: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grandparent_rating_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grandparent_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grandparent_guid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grandparent_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grandparent_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grandparent_thumb: Option<String>,
    #[serde(rename = "Children", skip_serializing_if = "Option::is_none")]
    pub children: Option<Children>,
}

/// Вложенные элементы: серии сезона, сезоны сериала.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Children {
    pub size: u32,
    #[serde(rename = "Metadata")]
    pub metadata: Vec<Metadata>,
}

/// Жанр или страна.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Tag {
    pub tag: String,
}

/// Человек: актёр (с ролью и порядком), режиссёр, сценарист, продюсер.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Person {
    pub tag: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<u32>,
}

/// Картинка: `coverPoster`, `background`, `clearLogo`, `snapshot`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Image {
    pub r#type: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Rating {
    pub image: String,
    pub r#type: String,
    pub value: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct GuidRef {
    pub id: String,
}

/// Ответ со списком элементов метаданных.
pub fn container(identifier: &str, items: Vec<Metadata>) -> MediaContainerWrap {
    let n = items.len() as u32;
    MediaContainerWrap { media_container: MediaContainer { offset: 0, total_size: n, identifier: identifier.into(), size: n, metadata: items, image: Vec::new() } }
}

/// Ответ на `/images`: вместо `Metadata` — `Image`.
pub fn images_container(identifier: &str, images: Vec<Image>) -> MediaContainerWrap {
    let n = images.len() as u32;
    MediaContainerWrap { media_container: MediaContainer { offset: 0, total_size: n, identifier: identifier.into(), size: n, metadata: Vec::new(), image: images } }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn to_json<T: Serialize>(v: &T) -> Value {
        serde_json::to_value(v).unwrap()
    }

    #[test]
    fn minimal_metadata_has_no_extra_keys() {
        let m = Metadata { title: "Брат".into(), ..Default::default() };
        assert_eq!(to_json(&m), json!({"type": "", "ratingKey": "", "key": "", "guid": "", "title": "Брат"}));
    }

    #[test]
    fn full_metadata_key_names() {
        let tag = || Tag { tag: "x".into() };
        let person = || Person { tag: "p".into(), thumb: Some("t".into()), role: Some("r".into()), order: Some(0) };
        let m = Metadata {
            kind: "movie".into(),
            rating_key: "kp-1".into(),
            key: "/library/metadata/kp-1".into(),
            guid: "g".into(),
            title: "T".into(),
            original_title: Some("O".into()),
            year: Some(1997),
            originally_available_at: Some("1997-05-17".into()),
            summary: Some("s".into()),
            tagline: Some("tl".into()),
            content_rating: Some("R".into()),
            duration: Some(6000000),
            thumb: Some("th".into()),
            art: Some("a".into()),
            image: vec![Image { r#type: "coverPoster".into(), url: "u".into() }],
            genre: vec![tag()],
            country: vec![tag()],
            role: vec![person()],
            director: vec![person()],
            writer: vec![person()],
            producer: vec![person()],
            rating: vec![Rating { image: "imdb://image.rating".into(), r#type: "audience".into(), value: 8.3 }],
            guids: vec![GuidRef { id: "imdb://tt0118767".into() }],
            ..Default::default()
        };
        let want = json!({
            "type": "movie", "ratingKey": "kp-1", "key": "/library/metadata/kp-1", "guid": "g", "title": "T",
            "originalTitle": "O", "year": 1997, "originallyAvailableAt": "1997-05-17", "summary": "s", "tagline": "tl",
            "contentRating": "R", "duration": 6000000, "thumb": "th", "art": "a",
            "Image": [{"type": "coverPoster", "url": "u"}],
            "Genre": [{"tag": "x"}], "Country": [{"tag": "x"}],
            "Role": [{"tag": "p", "thumb": "t", "role": "r", "order": 0}],
            "Director": [{"tag": "p", "thumb": "t", "role": "r", "order": 0}],
            "Writer": [{"tag": "p", "thumb": "t", "role": "r", "order": 0}],
            "Producer": [{"tag": "p", "thumb": "t", "role": "r", "order": 0}],
            "Rating": [{"image": "imdb://image.rating", "type": "audience", "value": 8.3}],
            "Guid": [{"id": "imdb://tt0118767"}]
        });
        assert_eq!(to_json(&m), want);
    }

    #[test]
    fn person_without_optional_fields() {
        assert_eq!(to_json(&Person { tag: "Иван".into(), ..Default::default() }), json!({"tag": "Иван"}));
    }

    #[test]
    fn container_shape() {
        let items = vec![Metadata { title: "A".into(), ..Default::default() }, Metadata { title: "B".into(), ..Default::default() }];
        let v = to_json(&container("prov", items));
        assert_eq!(v["MediaContainer"]["offset"], 0);
        assert_eq!(v["MediaContainer"]["totalSize"], 2);
        assert_eq!(v["MediaContainer"]["size"], 2);
        assert_eq!(v["MediaContainer"]["identifier"], "prov");
        assert_eq!(v["MediaContainer"]["Metadata"].as_array().unwrap().len(), 2);
        assert!(v["MediaContainer"].get("Image").is_none());
    }

    #[test]
    fn empty_container_keeps_counters_and_drops_arrays() {
        assert_eq!(
            to_json(&container("prov", Vec::new())),
            json!({"MediaContainer": {"offset": 0, "totalSize": 0, "identifier": "prov", "size": 0}})
        );
    }

    #[test]
    fn images_container_shape() {
        let v = to_json(&images_container("prov", vec![Image { r#type: "background".into(), url: "u".into() }]));
        assert_eq!(
            v,
            json!({"MediaContainer": {"offset": 0, "totalSize": 1, "identifier": "prov", "size": 1,
                "Image": [{"type": "background", "url": "u"}]}})
        );
    }
}
