//! The font families installed on this PC, for the widget font picker.

use windows::Win32::Globalization::GetUserDefaultLocaleName;
use windows::Win32::Graphics::DirectWrite::{DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory, IDWriteFontFamily};
use windows_core::{BOOL, PCWSTR, Result, w};

/// Family names as Windows shows them to this user, sorted; fonts of symbols are left out.
/// Empty when DirectWrite can't be asked.
pub fn installed() -> Vec<String> {
    sorted(list().unwrap_or_default())
}

/// Sorted without regard to case, each name once.
fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.retain(|n| !n.trim().is_empty());
    names.sort_by_cached_key(|n| (n.to_lowercase(), n.clone()));
    names.dedup_by_key(|n| n.to_lowercase());
    names
}

fn list() -> Result<Vec<String>> {
    let mut locale = [0u16; 85]; // LOCALE_NAME_MAX_LENGTH
    // SAFETY: DirectWrite and locale calls whose out-pointers are locals that outlive them.
    unsafe {
        GetUserDefaultLocaleName(&mut locale);
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let mut fonts = None;
        dwrite.GetSystemFontCollection(&mut fonts, false)?;
        let Some(fonts) = fonts else { return Ok(Vec::new()) };
        // A family that can't be read is left out.
        Ok((0..fonts.GetFontFamilyCount()).filter_map(|i| name(&fonts.GetFontFamily(i).ok()?, PCWSTR(locale.as_ptr())).ok()?).collect())
    }
}

/// The family's name in `locale`, else in English, else its first; `None` for a font of symbols.
///
/// # Safety
/// `locale` must point to a terminated string.
unsafe fn name(family: &IDWriteFontFamily, locale: PCWSTR) -> Result<Option<String>> {
    // SAFETY: calls on live DirectWrite objects; the buffer is as long as DirectWrite asked for.
    unsafe {
        if family.GetFont(0)?.IsSymbolFont().as_bool() {
            return Ok(None);
        }
        let names = family.GetFamilyNames()?;
        let (mut at, mut found) = (0, BOOL(0));
        names.FindLocaleName(locale, &mut at, &mut found)?;
        if !found.as_bool() {
            names.FindLocaleName(w!("en-us"), &mut at, &mut found)?;
        }
        let at = if found.as_bool() { at } else { 0 };
        let mut text = vec![0u16; names.GetStringLength(at)? as usize + 1];
        names.GetString(at, &mut text)?;
        text.pop(); // the terminator
        Ok(Some(String::from_utf16_lossy(&text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_sorted_without_regard_to_case_and_listed_once() {
        let names = ["verdana", "Arial", " ", "arial", "Bahnschrift", "Arial", "@x", ""].map(String::from).to_vec();
        assert_eq!(sorted(names), ["@x", "Arial", "Bahnschrift", "verdana"]);
    }

    #[test]
    fn this_pc_lists_its_fonts_without_the_symbol_ones() {
        let start = std::time::Instant::now();
        let names = installed();
        eprintln!("{} font families in {:?}", names.len(), start.elapsed());
        if let Ok(path) = std::env::var("WF_DUMP_FONTS") {
            std::fs::write(path, serde_json::to_string(&names).unwrap()).unwrap();
        }
        assert!(names.len() >= 20, "{names:?}");
        assert!(names.iter().any(|n| n == "Segoe UI") && names.iter().any(|n| n == "Arial"), "{names:?}");
        assert!(!names.iter().any(|n| n == "Wingdings" || n == "Webdings" || n == "Segoe MDL2 Assets"), "{names:?}");
        assert_eq!(names, sorted(names.clone()));
    }
}
