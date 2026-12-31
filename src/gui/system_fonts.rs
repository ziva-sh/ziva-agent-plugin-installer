use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

type Candidates = &'static [(&'static str, u32)];

#[cfg(windows)]
const SCRIPTS: &[Candidates] = &[
    &[("YuGothM.ttc", 0), ("msgothic.ttc", 2)],
    &[("malgun.ttf", 0)],
    &[("msyh.ttc", 0)],
];

#[cfg(target_os = "macos")]
const SCRIPTS: &[Candidates] = &[
    &[("ヒラギノ角ゴシック W3.ttc", 0)],
    &[("AppleSDGothicNeo.ttc", 0)],
    &[("Hiragino Sans GB.ttc", 0)],
];

#[cfg(not(any(windows, target_os = "macos")))]
const SCRIPTS: &[Candidates] = &[&[
    ("opentype/noto/NotoSansCJK-Regular.ttc", 0),
    ("noto-cjk/NotoSansCJK-Regular.ttc", 0),
    ("google-noto-cjk/NotoSansCJK-Regular.ttc", 0),
    ("google-noto-sans-cjk-vf-fonts/NotoSansCJK-VF.ttc", 0),
    ("truetype/droid/DroidSansFallbackFull.ttf", 0),
]];

pub fn append_cjk_fallbacks(fonts: &mut egui::FontDefinitions) {
    if let Some(dir) = font_dir() {
        append(fonts, &load(&dir, SCRIPTS));
    }
}

fn append(fonts: &mut egui::FontDefinitions, faces: &[(String, egui::FontData)]) {
    for (family_index, family) in fonts.families.values_mut().enumerate() {
        let primary = family
            .first()
            .and_then(|name| fonts.font_data.get(name))
            .and_then(|data| vertical_metrics(data));
        for (face_name, data) in faces {
            let tweak = egui::FontTweak {
                y_offset_factor: primary
                    .zip(vertical_metrics(data))
                    .map_or(0.0, |(primary, face)| baseline_shift(primary, face)),
                ..Default::default()
            };
            let name = format!("{face_name}:{family_index}");
            fonts
                .font_data
                .insert(name.clone(), Arc::new(data.clone().tweak(tweak)));
            family.push(name);
        }
    }
}

fn load(dir: &Path, scripts: &[Candidates]) -> Vec<(String, egui::FontData)> {
    scripts
        .iter()
        .filter_map(|candidates| {
            candidates.iter().find_map(|&(file, index)| {
                load_face(&dir.join(file), index).map(|data| (format!("system:{file}"), data))
            })
        })
        .collect()
}

fn load_face(path: &Path, index: u32) -> Option<egui::FontData> {
    let file = std::fs::File::open(path).ok()?;
    let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
    ab_glyph::FontRef::try_from_slice_and_index(&map, index).ok()?;
    let bytes: &'static memmap2::Mmap = Box::leak(Box::new(map));
    Some(egui::FontData {
        index,
        ..egui::FontData::from_static(bytes)
    })
}

#[derive(Clone, Copy)]
struct Metrics {
    ascent: f32,
    row_height: f32,
    height: f32,
}

fn vertical_metrics(data: &egui::FontData) -> Option<Metrics> {
    use ab_glyph::Font;
    let font = ab_glyph::FontRef::try_from_slice_and_index(&data.font, data.index).ok()?;
    let em = font.units_per_em()?;
    Some(Metrics {
        ascent: font.ascent_unscaled() / em,
        row_height: (font.height_unscaled() + font.line_gap_unscaled()) / em,
        height: font.height_unscaled() / em,
    })
}

fn baseline_shift(primary: Metrics, face: Metrics) -> f32 {
    let lower_by = face.ascent + 0.5 * (primary.row_height - face.row_height) - primary.ascent;
    -lower_by / face.height
}

#[cfg(windows)]
fn font_dir() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    extern "system" {
        fn GetSystemWindowsDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buffer = [0u16; 260];
    let len =
        unsafe { GetSystemWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() {
        return None;
    }
    Some(PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len])).join("Fonts"))
}

#[cfg(target_os = "macos")]
fn font_dir() -> Option<PathBuf> {
    Some(PathBuf::from("/System/Library/Fonts"))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn font_dir() -> Option<PathBuf> {
    Some(PathBuf::from("/usr/share/fonts"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTER: &[u8] = include_bytes!("../../resources/fonts/Inter-Regular.ttf");

    #[test]
    fn skips_missing_unparsable_and_out_of_range_faces() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("broken.ttc"), b"not a font").unwrap();
        std::fs::write(dir.path().join("face.ttf"), INTER).unwrap();
        let scripts: &[Candidates] = &[
            &[
                ("missing.ttc", 0),
                ("broken.ttc", 0),
                ("face.ttf", 1),
                ("face.ttf", 0),
            ],
            &[("missing.ttc", 0)],
        ];

        let faces = load(dir.path(), scripts);

        assert_eq!(faces.len(), 1);
        assert_eq!(faces[0].0, "system:face.ttf");
        assert_eq!(faces[0].1.index, 0);
    }

    #[test]
    fn fallback_baseline_matches_primary_font() {
        let emoji = (*egui::FontDefinitions::default().font_data["NotoEmoji-Regular"]).clone();
        let faces = [("emoji".to_string(), emoji)];
        let layout = |shift: bool| {
            let mut fonts = egui::FontDefinitions::empty();
            fonts
                .font_data
                .insert("inter".into(), Arc::new(egui::FontData::from_static(INTER)));
            fonts
                .families
                .insert(egui::FontFamily::Proportional, vec!["inter".into()]);
            append(&mut fonts, &faces);
            if !shift {
                for data in fonts.font_data.values_mut() {
                    *data = Arc::new((**data).clone().tweak(egui::FontTweak::default()));
                }
            }
            let fonts = egui::epaint::text::Fonts::new(1.0, 4096, fonts);
            let font = egui::FontId::proportional(400.0);
            let galley = fonts.layout_no_wrap("H\u{1F600}".into(), font, egui::Color32::WHITE);
            let [latin, emoji] = [0, 1].map(|i| galley.rows[0].glyphs[i]);
            (latin.pos.y, emoji.pos.y, emoji.uv_rect.offset.y)
        };

        let (latin, emoji, unshifted_offset) = layout(false);
        let (_, _, shifted_offset) = layout(true);
        let drawn_emoji = emoji + shifted_offset - unshifted_offset;

        assert!((latin - emoji).abs() > 4.0, "{latin} vs {emoji}");
        assert!(
            (latin - drawn_emoji).abs() <= 1.0,
            "{latin} vs {drawn_emoji}"
        );
    }
}
