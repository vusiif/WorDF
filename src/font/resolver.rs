//! Unified font resolution and cascade fallback engine.
//! License: GPL-3.0-or-later

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::Arc;

use crate::font::chain::FontFallbackChain;
use crate::font::cmap::FontCmap;
use crate::font::is_cjk_char;

#[derive(Clone, Debug)]
pub struct FontResolver {
    pub fallback_chain: FontFallbackChain,
    pub available_fonts: Vec<String>,
    pub primary_fallback_name: Option<String>,
    pub primary_fallback_bytes: Option<Cow<'static, [u8]>>,
    pub primary_cmap: Option<Arc<FontCmap>>,
    /// When true, the compiled-in embedded CJK font acts as primary fallback lazily
    /// without decompressing it until a CJK glyph lookup actually occurs.
    lazy_embedded_primary: bool,
}

impl FontResolver {
    pub fn new(
        fallback_chain: FontFallbackChain,
        available_fonts: Vec<String>,
        primary_fallback_name: Option<String>,
        primary_fallback_bytes: Option<Vec<u8>>,
    ) -> Self {
        Self::from_cow(
            fallback_chain,
            available_fonts,
            primary_fallback_name,
            primary_fallback_bytes.map(Cow::Owned),
        )
    }

    pub fn from_cow(
        fallback_chain: FontFallbackChain,
        available_fonts: Vec<String>,
        primary_fallback_name: Option<String>,
        primary_fallback_bytes: Option<Cow<'static, [u8]>>,
    ) -> Self {
        let primary_cmap = match &primary_fallback_bytes {
            Some(Cow::Borrowed(slice)) if crate::font::has_embedded_cjk_font() => {
                let embedded = crate::font::embedded_cjk_font_bytes();
                if !embedded.is_empty()
                    && std::ptr::eq(slice.as_ptr(), embedded.as_ptr())
                    && slice.len() == embedded.len()
                {
                    crate::font::get_or_init_embedded_font_cmap(slice)
                } else {
                    FontCmap::from_bytes(slice).map(Arc::new)
                }
            }
            Some(bytes) => FontCmap::from_bytes(bytes).map(Arc::new),
            None => None,
        };

        Self {
            fallback_chain,
            available_fonts,
            primary_fallback_name,
            primary_fallback_bytes,
            primary_cmap,
            lazy_embedded_primary: false,
        }
    }

    /// Creates a resolver whose primary fallback is lazily backed by the compiled-in
    /// embedded CJK font (when the `embedded-cjk-font` feature is enabled), avoiding
    /// eager decompression for pure-ASCII or custom-font documents.
    pub fn with_lazy_embedded(
        fallback_chain: FontFallbackChain,
        available_fonts: Vec<String>,
        primary_fallback_name: Option<String>,
    ) -> Self {
        Self {
            fallback_chain,
            available_fonts,
            primary_fallback_name,
            primary_fallback_bytes: None,
            primary_cmap: None,
            lazy_embedded_primary: crate::font::has_embedded_cjk_font(),
        }
    }

    /// Returns the effective primary fallback font name, falling back to the first
    /// font in `fallback_chain` if `primary_fallback_name` is unset.
    pub fn effective_fallback_name(&self) -> Option<&str> {
        self.primary_fallback_name
            .as_deref()
            .or_else(|| self.fallback_chain.primary_font_name())
    }

    /// True if this resolver is configured to use the compiled-in embedded CJK font.
    pub fn uses_embedded_font(&self) -> bool {
        if self.lazy_embedded_primary {
            return true;
        }
        if let Some(Cow::Borrowed(slice)) = self.primary_fallback_bytes {
            if crate::font::has_embedded_cjk_font() {
                let embedded = crate::font::embedded_cjk_font_bytes();
                return !embedded.is_empty()
                    && std::ptr::eq(slice.as_ptr(), embedded.as_ptr())
                    && slice.len() == embedded.len();
            }
        }
        false
    }

    /// True if either an explicit fallback chain or a primary fallback font is configured.
    pub fn has_fallback(&self) -> bool {
        !self.fallback_chain.is_empty() || self.primary_cmap.is_some() || self.lazy_embedded_primary
    }

    /// Queries the fallback chain and primary fallback font to find the first font covering `ch`.
    pub fn resolve_glyph(&self, ch: char) -> Option<&str> {
        // 1. Try explicit fallback chain in priority order
        if let Some(name) = self.fallback_chain.resolve_glyph(ch) {
            return Some(name);
        }

        // 2. Try explicit primary fallback font
        if let (Some(cmap), Some(ref bytes)) = (&self.primary_cmap, &self.primary_fallback_bytes) {
            if cmap.has_glyph(ch, bytes) {
                return self.primary_fallback_name.as_deref();
            }
        }

        // 3. Try lazy built-in embedded CJK font
        if self.lazy_embedded_primary {
            let embedded = crate::font::embedded_cjk_font_bytes();
            if let Some(cmap) = crate::font::get_or_init_embedded_font_cmap(embedded) {
                if cmap.has_glyph(ch, embedded) {
                    return self
                        .primary_fallback_name
                        .as_deref()
                        .or(Some(crate::font::EMBEDDED_CJK_FONT_NAME));
                }
            }
        }

        None
    }

    /// Resolves the fallback font for a single character, falling back to `default_font`
    /// when `ch` is not covered or no cmap is configured.
    pub fn resolve_font_for_char<'a>(
        &'a self,
        ch: char,
        default_font: Option<&'a str>,
    ) -> Option<&'a str> {
        self.resolve_glyph(ch).or(default_font)
    }

    /// Checks if a character has a resolved glyph in the available font ecosystem.
    /// If no fallback font or chain is active, returns true (coverage checking disabled).
    pub fn is_char_covered(&self, ch: char) -> bool {
        if !self.has_fallback() {
            return true;
        }
        self.resolve_glyph(ch).is_some()
    }

    /// Returns list of unique CJK characters in `text` that lack glyph coverage.
    pub fn find_missing_glyphs(&self, text: &str) -> Vec<char> {
        if !self.has_fallback() {
            return Vec::new();
        }
        let mut missing = Vec::new();
        let mut checked = HashSet::new();
        for c in text.chars() {
            if is_cjk_char(c) && checked.insert(c) && !self.is_char_covered(c) {
                missing.push(c);
            }
        }
        missing
    }

    /// Resolves the optimal fallback font family for an XML text run.
    pub fn resolve_font_for_run(&self, text: &str, default_font: Option<&str>) -> Option<String> {
        for c in text.chars() {
            if is_cjk_char(c) {
                if let Some(font) = self.resolve_glyph(c) {
                    return Some(font.to_string());
                }
            }
        }
        default_font
            .or_else(|| self.fallback_chain.primary_font_name())
            .map(|s| s.to_string())
    }

    /// Returns true if the font family name is recognized as an available system/configured font.
    pub fn is_font_available(&self, name: &str) -> bool {
        self.available_fonts
            .iter()
            .any(|f| f.eq_ignore_ascii_case(name))
    }
}
