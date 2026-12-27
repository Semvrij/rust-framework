use serde_json::{Value, json};

/// A device to visit a page on, with [`PendingPage::on`](super::PendingPage::on).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[expect(missing_docs, reason = "the variants name their devices")]
pub enum Device {
    Desktop,
    Mobile,
    IPhone15,
    IPhoneSe,
    IPadPro,
    IPadMini,
    Pixel8,
    GalaxyS24Ultra,
}

impl Device {
    pub(super) const fn size(self) -> (u32, u32) {
        match self {
            Self::Desktop => (1728, 1117),
            Self::Mobile => (375, 812),
            Self::IPhone15 => (393, 852),
            Self::IPhoneSe => (375, 667),
            Self::IPadPro => (1024, 1366),
            Self::IPadMini => (744, 1133),
            Self::Pixel8 => (412, 915),
            Self::GalaxyS24Ultra => (412, 891),
        }
    }

    pub(super) fn screen(self) -> Value {
        let ratio = match self {
            Self::Desktop | Self::Mobile | Self::IPhoneSe | Self::IPadPro | Self::IPadMini => 2.0,
            Self::Pixel8 => 2.625,
            Self::IPhone15 => 3.0,
            Self::GalaxyS24Ultra => 3.5,
        };

        json!({ "deviceScaleFactor": ratio, "mobile": self.has_touch() })
    }

    pub(super) fn has_touch(self) -> bool {
        self != Self::Desktop
    }
}
