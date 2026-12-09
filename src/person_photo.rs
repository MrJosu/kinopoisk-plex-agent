//! Фото людей для круга Plex. Кинопоиск отдаёт тесный портрет (лицо во весь кадр), а Plex вырезает круг из середины
//! картинки — лоб и подбородок не помещаются. Здесь портрет уменьшается и ставится посередине квадратного полотна,
//! вокруг — он же, размытый и притемнённый (подход из афиш `plex-follow`, другие размеры).

use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};

/// Сторона квадратного полотна.
const SIDE: u32 = 400;
/// Доля стороны полотна, которую занимает портрет (по высоте; широкая картинка — по ширине): 92 % = 368 точек.
const FIT: u32 = 368;
/// Размытие фона (гауссово, в точках полотна) и его яркость.
const BLUR: f32 = 16.0;
const DIM: f32 = 0.55;
/// Фон считается на полотне, уменьшенном вчетверо, и растягивается обратно.
const SHRINK: u32 = 4;
const QUALITY: u8 = 85;
/// Больше этого в ширину и высоту картинку не разбираем, и больше столько памяти на разбор не даём
/// (защита от «бомбы» в маленьком файле; настоящий исходник — 300×475).
const MAX_SIDE: u32 = 4000;
const MAX_ALLOC: u64 = 64 * 1024 * 1024;

/// JPEG или PNG → картинка, но не больше 4000 точек по стороне и не больше 64 МБ памяти на разбор.
pub fn decode_limited(src: &[u8]) -> Result<image::DynamicImage, String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(src))
        .with_guessed_format()
        .map_err(|e| format!("картинка не разобрана: {e}"))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    reader.decode().map_err(|e| format!("картинка не разобрана: {e}"))
}

/// JPEG или PNG → квадратный JPEG 400×400: портрет целиком посередине, вокруг — размытый притемнённый фон из него же.
pub fn fit_portrait(src: &[u8]) -> Result<Vec<u8>, String> {
    let photo = decode_limited(src)?;
    let (pw, ph) = (photo.width(), photo.height());
    if pw == 0 || ph == 0 {
        return Err("пустая картинка".into());
    }

    let small = photo.resize_to_fill(SIDE / SHRINK, SIDE / SHRINK, FilterType::Triangle).to_rgb8();
    let mut small = imageops::blur(&small, BLUR / SHRINK as f32);
    for c in small.iter_mut() {
        *c = (*c as f32 * DIM).round() as u8;
    }
    let mut canvas = imageops::resize(&small, SIDE, SIDE, FilterType::CatmullRom);

    // портрет целиком: упирается в 368 по высоте, а картинка шире своей высоты — по ширине
    let scale = f64::min(FIT as f64 / pw as f64, FIT as f64 / ph as f64);
    let fit = |side: u32| ((side as f64 * scale).round() as u32).clamp(1, FIT);
    let (w, h) = (fit(pw), fit(ph));
    let fitted = photo.resize_exact(w, h, FilterType::Lanczos3).to_rgb8();
    imageops::overlay(&mut canvas, &fitted, ((SIDE - w) / 2) as i64, ((SIDE - h) / 2) as i64);

    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, QUALITY)
        .encode_image(&canvas)
        .map_err(|e| format!("JPEG не записан: {e}"))?;
    Ok(out)
}

/// Номер человека из адреса фото вида `…/images/actor_iphone/iphone360_<id>.jpg` на хостах Кинопоиска; другое — `None`.
pub fn person_photo_id(url: &str) -> Option<i64> {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r"^https?://(?:st\.kp\.yandex\.net|www\.kinopoisk\.ru|kinopoisk\.ru)/images/actor_iphone/iphone360_(\d{1,9})\.jpg$")
            .expect("шаблон адреса фото")
    });
    let id: i64 = re.captures(url.trim())?.get(1)?.as_str().parse().ok()?;
    (id > 0).then_some(id)
}

/// Адрес фото через сервис картинок: `{url}` в шаблоне заменяется на исходный адрес, закодированный целиком
/// (кроме `A–Z a–z 0–9 - _ . ~` кодируется каждый байт UTF-8 как `%XX`).
pub fn proxied(template: &str, source_url: &str) -> String {
    let mut encoded = String::with_capacity(source_url.len() * 3);
    for b in source_url.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    template.replace("{url}", &encoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    const RED: [u8; 3] = [220, 30, 30];
    const BLUE: [u8; 3] = [30, 30, 220];

    fn jpeg(img: &RgbImage) -> Vec<u8> {
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, 95).encode_image(img).unwrap();
        out
    }

    fn made(src: &[u8]) -> RgbImage {
        let out = fit_portrait(src).expect("полотно не собрано");
        assert_eq!(&out[..2], &[0xFF, 0xD8], "на выходе должен быть JPEG");
        let img = image::load_from_memory(&out).expect("на выходе не картинка").to_rgb8();
        assert_eq!(img.dimensions(), (SIDE, SIDE));
        img
    }

    #[track_caller]
    fn near(img: &RgbImage, x: u32, y: u32, want: [u8; 3], tol: i32) {
        let got = img.get_pixel(x, y).0;
        assert!((0..3).all(|i| (got[i] as i32 - want[i] as i32).abs() <= tol), "точка ({x}, {y}): {got:?}, ждали {want:?} ± {tol}");
    }

    fn brightest(img: &RgbImage, x: u32, y: u32) -> u8 {
        *img.get_pixel(x, y).0.iter().max().unwrap()
    }

    #[test]
    fn portrait_is_centred_with_margins() {
        // 300×475 → 232×368, слева 84, сверху 16
        let src = jpeg(&RgbImage::from_fn(300, 475, |_, y| Rgb(if y < 237 { RED } else { BLUE })));
        let img = made(&src);
        near(&img, 200, 100, RED, 30);
        near(&img, 200, 300, BLUE, 30);
        // поля сверху и снизу — притемнённый фон, а не исходный цвет
        assert!(brightest(&img, 200, 8) < 180, "{:?}", img.get_pixel(200, 8));
        assert!(brightest(&img, 200, 392) < 180, "{:?}", img.get_pixel(200, 392));
        // по бокам — фон, темнее исходных цветов
        assert!(brightest(&img, 20, 200) < 180, "{:?}", img.get_pixel(20, 200));
        assert!(brightest(&img, 380, 200) < 180, "{:?}", img.get_pixel(380, 200));
    }

    #[test]
    fn landscape_fits_by_width() {
        // 600×300 → 368×184: слева и справа по 16, сверху и снизу по 108
        let img = made(&jpeg(&RgbImage::from_pixel(600, 300, Rgb([255, 255, 255]))));
        for (x, y) in [(20, 200), (379, 200), (200, 112), (200, 287)] {
            assert!(brightest(&img, x, y) > 215, "({x}, {y}) — уже картинка: {:?}", img.get_pixel(x, y));
        }
        for (x, y) in [(10, 200), (390, 200), (200, 100), (200, 300)] {
            assert!(brightest(&img, x, y) < 180, "({x}, {y}) — ещё фон: {:?}", img.get_pixel(x, y));
        }
    }

    #[test]
    fn png_is_accepted() {
        let mut png = Vec::new();
        RgbImage::from_pixel(50, 80, Rgb(RED))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        made(&png);
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(fit_portrait(b"not an image").is_err());
        assert!(fit_portrait(b"").is_err());
    }

    /// PNG с заголовком на 20000×20000 и крохотным телом: должен отвергаться пределом, а не обрывом файла.
    fn png_declaring(w: u32, h: u32) -> Vec<u8> {
        fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let mut body = kind.to_vec();
            body.extend_from_slice(data);
            out.extend_from_slice(&body);
            let mut crc = 0xFFFF_FFFFu32;
            for b in &body {
                crc ^= *b as u32;
                for _ in 0..8 {
                    crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
                }
            }
            out.extend_from_slice(&(!crc).to_be_bytes());
        }
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &[0x78, 0x9C, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]);
        chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn oversized_declared_image_is_rejected_by_limits() {
        let err = fit_portrait(&png_declaring(20000, 20000)).unwrap_err();
        assert!(err.to_lowercase().contains("limit") || err.contains("предел") || err.contains("Limit"), "{err}");
        // настоящая картинка 5000×10 тоже не проходит по размеру
        let mut png = Vec::new();
        RgbImage::from_pixel(5000, 10, Rgb(RED)).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let err = fit_portrait(&png).unwrap_err();
        assert!(err.to_lowercase().contains("limit"), "{err}");
        // а 4000×10 проходит
        let mut ok = Vec::new();
        RgbImage::from_pixel(4000, 10, Rgb(RED)).write_to(&mut std::io::Cursor::new(&mut ok), image::ImageFormat::Png).unwrap();
        made(&ok);
    }

    #[test]
    fn photo_id_from_url() {
        assert_eq!(person_photo_id("https://st.kp.yandex.net/images/actor_iphone/iphone360_25250.jpg"), Some(25250));
        assert_eq!(person_photo_id("http://kinopoisk.ru/images/actor_iphone/iphone360_7.jpg"), Some(7));
        assert_eq!(person_photo_id("https://www.kinopoisk.ru/images/actor_iphone/iphone360_25250.jpg"), Some(25250));
        assert_eq!(person_photo_id("https://example.com/images/actor_iphone/iphone360_25250.jpg"), None);
        assert_eq!(person_photo_id("https://st.kp.yandex.net/images/actor/25250.jpg"), None);
        assert_eq!(person_photo_id("https://st.kp.yandex.net/images/actor_iphone/iphone360_0.jpg"), None);
        assert_eq!(person_photo_id("https://st.kp.yandex.net/images/actor_iphone/iphone360_1234567890.jpg"), None);
    }

    #[test]
    fn proxied_url() {
        assert_eq!(
            proxied("https://wsrv.nl/?url={url}&w=400&h=400&fit=contain&cbg=202020&output=jpg&q=85",
                    "https://st.kp.yandex.net/images/actor_iphone/iphone360_25250.jpg"),
            "https://wsrv.nl/?url=https%3A%2F%2Fst.kp.yandex.net%2Fimages%2Factor_iphone%2Fiphone360_25250.jpg&w=400&h=400&fit=contain&cbg=202020&output=jpg&q=85");
        // всё, кроме A–Z a–z 0–9 - _ . ~, кодируется; кириллица — по байтам UTF-8
        assert_eq!(proxied("{url}", "a-b_c.d~e f/é?&=#"), "a-b_c.d~e%20f%2F%C3%A9%3F%26%3D%23");
    }

    /// Ручная проверка глазами: `PERSON_FIT_IN=<вход> PERSON_FIT_OUT=<выход> cargo test --lib eye_check -- --ignored`.
    #[test]
    #[ignore]
    fn eye_check() {
        let (Ok(from), Ok(to)) = (std::env::var("PERSON_FIT_IN"), std::env::var("PERSON_FIT_OUT")) else { panic!("нужны PERSON_FIT_IN и PERSON_FIT_OUT") };
        let src = std::fs::read(from).unwrap();
        let t = std::time::Instant::now();
        let out = fit_portrait(&src).unwrap();
        println!("fit_portrait: {} байт на выходе, {} мс", out.len(), t.elapsed().as_millis());
        std::fs::write(to, out).unwrap();
    }
}
