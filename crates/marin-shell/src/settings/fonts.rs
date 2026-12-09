//! The font families installed on the system, for the font pickers.

/// Every installed family's name, unsorted; empty when the system cannot list them.
#[cfg(target_os = "macos")]
pub fn installed() -> Vec<String> {
    use objc2_core_foundation::{CFArray, CFRetained, CFString};
    use objc2_core_text::CTFontManagerCopyAvailableFontFamilyNames;

    let names = unsafe { CTFontManagerCopyAvailableFontFamilyNames() };
    let names: CFRetained<CFArray<CFString>> = unsafe { CFRetained::cast_unchecked(names) };
    names.iter().map(|n| n.to_string()).collect()
}

/// Every installed family's name, in Japanese where the font has one.
#[cfg(windows)]
pub fn installed() -> Vec<String> {
    use nsh_platform_windows::windows::Win32::Graphics::DirectWrite::{
        DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory, IDWriteLocalizedStrings,
    };
    use nsh_platform_windows::windows::core::{BOOL, w};

    fn name(names: &IDWriteLocalizedStrings) -> Option<String> {
        unsafe {
            let mut index = 0;
            let mut exists = BOOL(0);
            for locale in [w!("ja-jp"), w!("en-us")] {
                names.FindLocaleName(locale, &mut index, &mut exists).ok()?;
                if exists.as_bool() {
                    break;
                }
            }
            if !exists.as_bool() {
                index = 0;
            }
            let len = names.GetStringLength(index).ok()? as usize;
            let mut buf = vec![0u16; len + 1];
            names.GetString(index, &mut buf).ok()?;
            Some(String::from_utf16_lossy(&buf[..len]))
        }
    }

    let list = || -> Option<Vec<String>> {
        unsafe {
            let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            let mut collection = None;
            factory.GetSystemFontCollection(&mut collection, false).ok()?;
            let collection = collection?;
            Some((0..collection.GetFontFamilyCount()).filter_map(|i| name(&collection.GetFontFamily(i).ok()?.GetFamilyNames().ok()?)).collect())
        }
    };
    list().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_system_lists_its_font_families() {
        let names = super::installed();
        assert!(!names.is_empty());
        assert!(names.iter().all(|n| !n.is_empty()));
    }
}
