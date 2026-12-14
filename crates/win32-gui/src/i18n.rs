use std::sync::atomic::{AtomicU8, Ordering};

/// UI language (`0` = Vietnamese, `1` = English).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Lang {
    Vi = 0,
    En = 1,
}

impl Lang {
    #[inline]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::En,
            _ => Self::Vi,
        }
    }

    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

static CURRENT_LANG: AtomicU8 = AtomicU8::new(0);

#[inline]
pub fn set_lang(l: Lang) {
    CURRENT_LANG.store(l.as_u8(), Ordering::Relaxed);
}

#[inline]
pub fn is_en() -> bool {
    CURRENT_LANG.load(Ordering::Relaxed) == 1
}

/// Zero-allocation bilingual UI string selector (`vi` when Vietnamese, `en` when English).
#[inline]
pub fn tr<'a>(vi: &'a str, en: &'a str) -> &'a str {
    if is_en() {
        en
    } else {
        vi
    }
}
