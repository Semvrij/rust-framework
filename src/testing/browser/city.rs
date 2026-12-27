/// A city to visit a page from, with [`PendingPage::from`](super::PendingPage::from).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[expect(missing_docs, reason = "the variants name their cities")]
pub enum City {
    Amsterdam,
    Berlin,
    Chicago,
    Houston,
    London,
    LosAngeles,
    Miami,
    NewYork,
    Paris,
    SanFrancisco,
    Sydney,
    Tokyo,
    Toronto,
}

impl City {
    pub(super) const fn position(self) -> (f64, f64) {
        match self {
            Self::Amsterdam => (52.3676, 4.9041),
            Self::Berlin => (52.52, 13.405),
            Self::Chicago => (41.8781, -87.6298),
            Self::Houston => (29.7604, -95.3698),
            Self::London => (51.5074, -0.1278),
            Self::LosAngeles => (34.0522, -118.2437),
            Self::Miami => (25.7617, -80.1918),
            Self::NewYork => (40.7128, -74.006),
            Self::Paris => (48.8566, 2.3522),
            Self::SanFrancisco => (37.7749, -122.4194),
            Self::Sydney => (-33.8688, 151.2093),
            Self::Tokyo => (35.6895, 139.6917),
            Self::Toronto => (43.6532, -79.3832),
        }
    }

    pub(super) const fn timezone(self) -> &'static str {
        match self {
            Self::Amsterdam => "Europe/Amsterdam",
            Self::Berlin => "Europe/Berlin",
            Self::Chicago | Self::Houston => "America/Chicago",
            Self::London => "Europe/London",
            Self::LosAngeles | Self::SanFrancisco => "America/Los_Angeles",
            Self::Miami | Self::NewYork => "America/New_York",
            Self::Paris => "Europe/Paris",
            Self::Sydney => "Australia/Sydney",
            Self::Tokyo => "Asia/Tokyo",
            Self::Toronto => "America/Toronto",
        }
    }

    pub(super) const fn locale(self) -> &'static str {
        match self {
            Self::Amsterdam => "nl-NL",
            Self::Berlin => "de-DE",
            Self::Chicago | Self::Houston | Self::LosAngeles | Self::Miami | Self::NewYork | Self::SanFrancisco => {
                "en-US"
            }
            Self::London => "en-GB",
            Self::Paris => "fr-FR",
            Self::Sydney => "en-AU",
            Self::Tokyo => "ja-JP",
            Self::Toronto => "en-CA",
        }
    }
}
