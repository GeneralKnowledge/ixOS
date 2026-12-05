//! What the preview shows of a profile. Every rule about showing is here, so
//! SwiftUI only lays it out:
//!
//! - A price is shown only once a person has verified it; the others are
//!   counted, so the screen can say some are left out.
//! - While the business hasn't agreed (`preview.status` is `concept`), every
//!   screen carries the concept label.
//! - The words (Lessons, Book a lesson) come from the business's category.
//! - Calls, emails, maps and the book button are URLs made here; the book
//!   button only ever opens the business's own page or contacts it.

use std::path::Path;

use business_profile::{ActionKind, Category, Field, FontStyle, PreviewStatus, Profile, Weekday};

/// The label every screen of a concept preview carries, as the spec words it.
pub const CONCEPT_LABEL: &str = "Concept preview, not an official app";

/// One business, ready to show.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct BusinessView {
    pub id: String,
    pub name: String,
    pub tagline: Option<String>,
    pub description: Option<String>,
    /// The kind of business, in words ("Riding school").
    pub category: String,
    /// `#RRGGBB`, the business's own colours, as the site has them.
    pub primary_color: Option<String>,
    pub accent_color: Option<String>,
    /// The brand colour made readable, for light and dark mode. None when
    /// the profile has no colour: the preview keeps ForgeUI's own.
    pub brand: Option<BrandColors>,
    /// The store's look, from its theme: the nearest Apple system face for its
    /// heading and body fonts (its own font files are never used), and its
    /// button corner radius in points. `Standard` and None keep ForgeUI's.
    pub heading_face: FontFace,
    pub body_face: FontFace,
    pub corner_radius: Option<u32>,
    /// The site's theme and version ("Dawn 15.2"), for the person checking it.
    pub theme_name: Option<String>,
    /// Where the logo and hero image are on the phone.
    pub logo_path: Option<String>,
    pub hero_path: Option<String>,
    pub words: Words,
    pub services: Vec<ServiceView>,
    /// The services with one name gathered into one card: "Private lesson"
    /// at 30 and 45 minutes is one group with two options.
    pub service_groups: Vec<ServiceGroup>,
    /// Prices on the site that no person has checked yet, so not shown.
    pub hidden_prices: u32,
    /// What the shop sells, in the store's order.
    pub products: Vec<ProductView>,
    /// The products by type, in the order each type first appears. Empty
    /// when every product has the same type (or none): one grid is enough.
    pub product_groups: Vec<ProductGroup>,
    pub hours: Vec<DayHours>,
    /// The same hours as spans, for working out whether they're open now.
    pub open_spans: Vec<OpenSpan>,
    pub contact: Vec<ContactView>,
    pub book: Option<BookView>,
    /// `Some(CONCEPT_LABEL)` on every screen while the business hasn't agreed.
    pub concept_label: Option<String>,
}

/// The Apple system face nearest a site's font: SF, New York, SF Rounded or
/// SF Mono.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontFace {
    Standard,
    Serif,
    Rounded,
    Mono,
}

fn face(font: &Option<Field<business_profile::Font>>) -> FontFace {
    match font.as_ref().map(|f| f.value.style) {
        Some(FontStyle::Serif) => FontFace::Serif,
        Some(FontStyle::Rounded) => FontFace::Rounded,
        Some(FontStyle::Mono) => FontFace::Mono,
        Some(FontStyle::Sans) | None => FontFace::Standard,
    }
}

/// One brand colour as the screens use it, in light and dark mode, each as
/// `0xRRGGBB`: `solid` fills (the header, the book button), `on_solid` is text
/// on it, `text` is the colour as text on the screen's background. Each pair
/// passes WCAG AA (4.5:1): the site's colour is darkened (light mode) or
/// lightened (dark mode) only as far as that takes.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct BrandColors {
    pub light_solid: u32,
    pub light_on_solid: u32,
    pub light_text: u32,
    pub dark_solid: u32,
    pub dark_on_solid: u32,
    pub dark_text: u32,
}

/// The backgrounds text sits on: iOS's grouped background in light mode,
/// and its raised card colour in dark mode (the hardest of each).
const LIGHT_BACKGROUND: u32 = 0xF2F2F7;
const DARK_BACKGROUND: u32 = 0x2C2C2E;
const AA: f64 = 4.5;

fn channels(rgb: u32) -> [f64; 3] {
    [(rgb >> 16) & 0xFF, (rgb >> 8) & 0xFF, rgb & 0xFF].map(|c| c as f64 / 255.0)
}

fn luminance(rgb: u32) -> f64 {
    let [r, g, b] = channels(rgb).map(|c| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// WCAG contrast ratio of two colours.
pub fn contrast(a: u32, b: u32) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// `rgb` mixed `t` (0 to 1) of the way to `towards`.
fn mix(rgb: u32, towards: u32, t: f64) -> u32 {
    let (a, b) = (channels(rgb), channels(towards));
    let c: Vec<u32> = (0..3)
        .map(|i| ((a[i] + (b[i] - a[i]) * t) * 255.0).round() as u32)
        .collect();
    (c[0] << 16) | (c[1] << 8) | c[2]
}

/// The least mix of `rgb` towards `towards` that reads at AA on `background`.
fn readable(rgb: u32, towards: u32, background: u32) -> u32 {
    (0..=20)
        .map(|step| mix(rgb, towards, step as f64 / 20.0))
        .find(|&c| contrast(c, background) >= AA)
        .unwrap_or(towards)
}

/// White or black, whichever reads better on `solid`.
fn on(solid: u32) -> u32 {
    if contrast(solid, 0xFFFFFF) >= contrast(solid, 0x000000) {
        0xFFFFFF
    } else {
        0x000000
    }
}

/// `#RRGGBB` as a number.
pub fn parse_hex(colour: &str) -> Option<u32> {
    let hex = colour.strip_prefix('#')?;
    (hex.len() == 6).then(|| u32::from_str_radix(hex, 16).ok())?
}

pub fn brand_colors(colour: u32) -> BrandColors {
    let light_text = readable(colour, 0x000000, LIGHT_BACKGROUND);
    let dark_text = readable(colour, 0xFFFFFF, DARK_BACKGROUND);
    // A solid keeps the site's colour when white or black text reads on it.
    let solid = |fallback: u32| {
        if contrast(colour, on(colour)) >= AA {
            colour
        } else {
            fallback
        }
    };
    let (light_solid, dark_solid) = (solid(light_text), solid(dark_text));
    BrandColors {
        light_solid,
        light_on_solid: on(light_solid),
        light_text,
        dark_solid,
        dark_on_solid: on(dark_solid),
        dark_text,
    }
}

/// The category's vocabulary.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct Words {
    /// The Services screen's title: Lessons, Treatments, Services.
    pub services_title: String,
    /// The primary action: Book a lesson, Ask for a quote.
    pub book_label: String,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct ServiceView {
    pub name: String,
    /// "£45.00", only when a person has verified it.
    pub price: Option<String>,
    /// "30 min", "1 hr 30 min".
    pub duration: Option<String>,
    pub notes: Option<String>,
}

/// One thing the shop sells.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct ProductView {
    pub name: String,
    /// "£34.00", or "from £34.00" when its options cost different amounts;
    /// only prices a person has verified.
    pub price: Option<String>,
    /// Where its photos are on the phone; the first is the main one.
    pub image_paths: Vec<String>,
    /// Its page on the shop's own store, opened in the in-app browser.
    pub url: Option<String>,
    pub description: Option<String>,
    /// The store says it isn't for sale now.
    pub sold_out: bool,
    /// The store's own grouping, such as "Saddle pads".
    pub product_type: Option<String>,
    pub variants: Vec<VariantView>,
    /// "Prices last checked on 28 November 2026. Confirm the current price
    /// on the store.": the preview is a snapshot, never a live catalogue.
    pub price_note: Option<String>,
}

/// One option of a product: a size or colour.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct VariantView {
    pub name: String,
    /// Only when a person has verified it.
    pub price: Option<String>,
    pub sold_out: bool,
}

/// Products of one type, for browsing the shop by group.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct ProductGroup {
    /// The store's product type, or "More" for products without one.
    pub name: String,
    /// Indexes into `BusinessView.products`, in the store's order.
    pub products: Vec<u32>,
}

/// One way to take a service: a length and its price.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct ServiceOption {
    /// "30 min", or None when the site gives no length.
    pub duration: Option<String>,
    /// Only when a person has verified it.
    pub price: Option<String>,
    /// Notes that belong to this option only.
    pub notes: Option<String>,
}

/// Services that share a name, shown as one card.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct ServiceGroup {
    pub name: String,
    /// Notes every option shares.
    pub notes: Option<String>,
    pub options: Vec<ServiceOption>,
    /// "£27.50" for one price, "from £27.50" for several, None without one.
    pub price_summary: Option<String>,
}

/// One opening period: `weekday` 0 is Monday; minutes since midnight, and
/// `closes` may pass 1440 for a period that runs past midnight.
#[derive(uniffi::Record, Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenSpan {
    pub weekday: u8,
    pub opens: u32,
    pub closes: u32,
}

/// Whether the business is open at a moment, in words.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct OpenStatus {
    pub open: bool,
    /// "Open until 19:00", "Closes soon, at 19:00", "Opens at 10:00",
    /// "Opens tomorrow at 09:00", "Opens Wednesday at 10:00".
    pub text: String,
}

/// A day's opening times, in week order.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct DayHours {
    pub day: String,
    /// "09:00 to 17:00", several joined with commas.
    pub times: String,
}

#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContactKind {
    Phone,
    Email,
    Address,
    Website,
}

/// A way to reach the business, with the URL that does it.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct ContactView {
    pub kind: ContactKind,
    /// What the row shows: the number, the address, the site's name.
    pub label: String,
    /// `tel:`, `mailto:`, an Apple Maps link or the https page.
    pub url: String,
}

#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookKind {
    /// Their own booking page, opened in an in-app browser.
    Page,
    Call,
    Email,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct BookView {
    pub label: String,
    pub url: String,
    pub kind: BookKind,
}

pub fn category_name(category: Category) -> &'static str {
    match category {
        Category::RidingSchool => "Riding school",
        Category::HairAndBeauty => "Hair and beauty",
        Category::Trades => "Trades",
        Category::ProfessionalServices => "Professional services",
        Category::Shop => "Shop",
        Category::Other => "Local business",
    }
}

pub fn words(category: Category) -> Words {
    let (services, book) = match category {
        Category::RidingSchool => ("Lessons", "Book a Lesson"),
        Category::HairAndBeauty => ("Treatments", "Book an Appointment"),
        Category::Trades => ("Services", "Ask for a Quote"),
        Category::ProfessionalServices => ("Services", "Book an Appointment"),
        Category::Shop => ("Services", "Get in Touch"),
        Category::Other => ("Services", "Get in Touch"),
    };
    Words {
        services_title: services.into(),
        book_label: book.into(),
    }
}

pub fn concept_label(profile: &Profile) -> Option<String> {
    (profile.preview.status == PreviewStatus::Concept).then(|| CONCEPT_LABEL.to_string())
}

/// "£45.00", "€12", "30.00 CHF".
pub fn format_price(amount: &str, currency: &str) -> String {
    match currency {
        "GBP" => format!("£{amount}"),
        "EUR" => format!("€{amount}"),
        "USD" => format!("${amount}"),
        _ => format!("{amount} {currency}"),
    }
}

/// "45 min", "1 hr", "1 hr 30 min".
pub fn format_duration(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} hr"),
        (h, m) => format!("{h} hr {m} min"),
    }
}

fn day_name(day: Weekday) -> &'static str {
    match day {
        Weekday::Monday => "Monday",
        Weekday::Tuesday => "Tuesday",
        Weekday::Wednesday => "Wednesday",
        Weekday::Thursday => "Thursday",
        Weekday::Friday => "Friday",
        Weekday::Saturday => "Saturday",
        Weekday::Sunday => "Sunday",
    }
}

const WEEK: [Weekday; 7] = [
    Weekday::Monday,
    Weekday::Tuesday,
    Weekday::Wednesday,
    Weekday::Thursday,
    Weekday::Friday,
    Weekday::Saturday,
    Weekday::Sunday,
];

pub fn hours(periods: &[Field<business_profile::OpeningPeriod>]) -> Vec<DayHours> {
    WEEK.iter()
        .filter_map(|&day| {
            let mut times: Vec<(&str, &str)> = periods
                .iter()
                .filter(|p| p.value.day == day)
                .map(|p| (p.value.opens.as_str(), p.value.closes.as_str()))
                .collect();
            if times.is_empty() {
                return None;
            }
            times.sort();
            times.dedup();
            let times = times
                .iter()
                .map(|(o, c)| format!("{o} to {c}"))
                .collect::<Vec<_>>()
                .join(", ");
            Some(DayHours {
                day: day_name(day).into(),
                times,
            })
        })
        .collect()
}

fn minutes(hhmm: &str) -> Option<u32> {
    let (h, m) = hhmm.split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h <= 24 && m < 60 && h * 60 + m <= 1440).then_some(h * 60 + m)
}

pub fn open_spans(periods: &[Field<business_profile::OpeningPeriod>]) -> Vec<OpenSpan> {
    let mut spans: Vec<OpenSpan> = periods
        .iter()
        .filter_map(|p| {
            let weekday = WEEK.iter().position(|&d| d == p.value.day)? as u8;
            let opens = minutes(&p.value.opens)?;
            let mut closes = minutes(&p.value.closes)?;
            if closes <= opens {
                closes += 1440;
            }
            Some(OpenSpan {
                weekday,
                opens,
                closes,
            })
        })
        .collect();
    spans.sort_by_key(|s| (s.weekday, s.opens));
    spans.dedup();
    spans
}

fn clock(minute: u32) -> String {
    let m = minute % 1440;
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// Whether they're open on `weekday` (0 is Monday) at `minute` past
/// midnight, local time. None when the site gives no hours.
pub fn open_status(spans: &[OpenSpan], weekday: u8, minute: u32) -> Option<OpenStatus> {
    if spans.is_empty() || weekday > 6 || minute >= 1440 {
        return None;
    }
    // Open now: on a week-long timeline (with last and next week's spans,
    // so Sunday night runs into Monday), find the span holding now, then
    // follow spans that touch or overlap it to where they really close.
    const WEEK_MINUTES: u32 = 7 * 1440;
    let now = u32::from(weekday) * 1440 + minute + WEEK_MINUTES;
    let timeline: Vec<(u32, u32)> = (0..3)
        .flat_map(|w| {
            spans.iter().map(move |s| {
                let start = w * WEEK_MINUTES + u32::from(s.weekday) * 1440;
                (start + s.opens, start + s.closes)
            })
        })
        .collect();
    let holding = timeline
        .iter()
        .filter(|(o, c)| *o <= now && now < *c)
        .map(|&(_, c)| c)
        .max();
    if let Some(mut end) = holding {
        while let Some(later) = timeline
            .iter()
            .filter(|(o, c)| *o <= end && *c > end)
            .map(|&(_, c)| c)
            .max()
        {
            end = later;
            if end - now >= WEEK_MINUTES {
                return Some(OpenStatus {
                    open: true,
                    text: "Open 24 hours".into(),
                });
            }
        }
        let left = end - now;
        let closes = clock(end);
        let text = if left <= 60 {
            format!("Closes soon, at {closes}")
        } else {
            format!("Open until {closes}")
        };
        return Some(OpenStatus { open: true, text });
    }
    // The next opening, from later today through the same day next week.
    for ahead in 0..=7u8 {
        let day = (weekday + ahead) % 7;
        let next = spans
            .iter()
            .filter(|s| s.weekday == day && (ahead > 0 || s.opens > minute))
            .map(|s| s.opens)
            .min();
        if let Some(opens) = next {
            let at = clock(opens);
            let text = match ahead {
                0 => format!("Opens at {at}"),
                1 => format!("Opens tomorrow at {at}"),
                _ => format!("Opens {} at {at}", day_name(WEEK[day as usize])),
            };
            return Some(OpenStatus { open: false, text });
        }
    }
    None
}

/// The services gathered by name, in the order the site lists them.
pub fn service_groups(services: &[business_profile::Service]) -> Vec<ServiceGroup> {
    let mut groups: Vec<(String, Vec<&business_profile::Service>)> = Vec::new();
    for s in services {
        let key = s.name.value.trim().to_lowercase();
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, members)) => members.push(s),
            None => groups.push((key, vec![s])),
        }
    }
    groups
        .into_iter()
        .map(|(_, members)| {
            let notes: Vec<Option<&str>> = members
                .iter()
                .map(|s| s.notes.as_ref().map(|n| n.value.as_str()))
                .collect();
            let shared = notes.windows(2).all(|w| w[0] == w[1]);
            let options: Vec<ServiceOption> = members
                .iter()
                .map(|s| ServiceOption {
                    duration: s
                        .duration_minutes
                        .as_ref()
                        .map(|d| format_duration(d.value)),
                    price: s
                        .shown_price()
                        .map(|p| format_price(&p.amount, &p.currency)),
                    notes: if shared {
                        None
                    } else {
                        s.notes.as_ref().map(|n| n.value.clone())
                    },
                })
                .collect();
            let prices: Vec<&business_profile::Price> =
                members.iter().filter_map(|s| s.shown_price()).collect();
            let cheapest = prices
                .iter()
                .filter_map(|p| p.amount.parse::<f64>().ok().map(|a| (a, *p)))
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, p)| format_price(&p.amount, &p.currency));
            let same_currency = prices.windows(2).all(|w| w[0].currency == w[1].currency);
            let price_summary = match prices.len() {
                0 => None,
                1 => cheapest,
                _ if same_currency => cheapest.map(|c| format!("from {c}")),
                _ => None,
            };
            ServiceGroup {
                name: members[0].name.value.clone(),
                notes: if shared {
                    notes[0].map(str::to_string)
                } else {
                    None
                },
                options,
                price_summary,
            }
        })
        .collect()
}

/// A `tel:` URL from a number as the site writes it, or None if it has no digits.
pub fn tel_url(number: &str) -> Option<String> {
    let number = number.trim();
    // "+44 (0)1506 ..." shows the trunk 0 for local callers; dialled after
    // the country code it reaches the wrong number.
    let number = if number.starts_with('+') {
        number.replace("(0)", "")
    } else {
        number.to_string()
    };
    let mut out = String::new();
    for c in number.chars() {
        if c.is_ascii_digit() || (c == '+' && out.is_empty()) {
            out.push(c);
        }
    }
    out.chars()
        .any(|c| c.is_ascii_digit())
        .then(|| format!("tel:{out}"))
}

/// An Apple Maps search for the address.
pub fn maps_url(address: &str) -> String {
    let query: String = url::form_urlencoded::byte_serialize(address.as_bytes()).collect();
    format!("https://maps.apple.com/?q={query}")
}

/// What a link row shows: the host without `www.`.
fn site_name(link: &str) -> String {
    url::Url::parse(link)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h.trim_start_matches("www.").to_string())
        })
        .unwrap_or_else(|| link.to_string())
}

pub fn contact(profile: &Profile) -> Vec<ContactView> {
    let c = &profile.contact;
    let mut out = Vec::new();
    if let Some(phone) = &c.phone {
        if let Some(url) = tel_url(&phone.value) {
            out.push(ContactView {
                kind: ContactKind::Phone,
                label: phone.value.trim().to_string(),
                url,
            });
        }
    }
    if let Some(email) = &c.email {
        out.push(ContactView {
            kind: ContactKind::Email,
            label: email.value.clone(),
            url: format!("mailto:{}", email.value),
        });
    }
    if let Some(address) = &c.address {
        out.push(ContactView {
            kind: ContactKind::Address,
            label: address.value.clone(),
            url: maps_url(&address.value),
        });
    }
    for link in &c.social {
        out.push(ContactView {
            kind: ContactKind::Website,
            label: site_name(&link.value),
            url: link.value.clone(),
        });
    }
    out
}

pub fn book(profile: &Profile) -> Option<BookView> {
    let action = profile.actions.book.as_ref()?;
    let label = words(profile.category).book_label;
    let kind = match action.kind {
        ActionKind::Link => BookKind::Page,
        ActionKind::Contact if action.value.starts_with("tel:") => BookKind::Call,
        ActionKind::Contact => BookKind::Email,
        // Refused by the profile's own check; never shown.
        ActionKind::Live => return None,
    };
    Some(BookView {
        label,
        url: action.value.clone(),
        kind,
    })
}

/// Products grouped by type, in first-seen order; empty when there is
/// only one group.
pub fn product_groups(products: &[ProductView]) -> Vec<ProductGroup> {
    let mut groups: Vec<ProductGroup> = Vec::new();
    for (i, p) in products.iter().enumerate() {
        let name = p.product_type.clone().unwrap_or_else(|| "More".into());
        match groups.iter_mut().find(|g| g.name == name) {
            Some(g) => g.products.push(i as u32),
            None => groups.push(ProductGroup {
                name,
                products: vec![i as u32],
            }),
        }
    }
    // "More" goes last, whatever order the store lists things in.
    groups.sort_by_key(|g| g.name == "More");
    if groups.len() < 2 {
        groups.clear();
    }
    groups
}

/// "2026-11-28T10:00:00Z" as "28 November 2026".
pub fn day_text(stamp: &str) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let year = stamp.get(0..4)?.parse::<u32>().ok()?;
    let month = stamp.get(5..7)?.parse::<usize>().ok()?;
    let day = stamp.get(8..10)?.parse::<u32>().ok()?;
    let name = MONTHS.get(month.checked_sub(1)?)?;
    Some(format!("{day} {name} {year}"))
}

/// The view of `profile`, with its images in `folder`.
pub fn business(profile: &Profile, folder: &Path) -> BusinessView {
    let image = |f: &Option<Field<String>>| {
        f.as_ref()
            .map(|f| folder.join(&f.value).to_string_lossy().into_owned())
    };
    let colour = |f: &Option<Field<String>>| f.as_ref().map(|f| f.value.clone());
    let mut hidden_prices = 0;
    let services = profile
        .services
        .iter()
        .map(|s| {
            let price = s
                .shown_price()
                .map(|p| format_price(&p.amount, &p.currency));
            if s.price.is_some() && price.is_none() {
                hidden_prices += 1;
            }
            ServiceView {
                name: s.name.value.clone(),
                price,
                duration: s
                    .duration_minutes
                    .as_ref()
                    .map(|d| format_duration(d.value)),
                notes: s.notes.as_ref().map(|n| n.value.clone()),
            }
        })
        .collect();
    let products = profile
        .products
        .iter()
        .map(|p| {
            let price = p
                .shown_price()
                .map(|v| format_price(&v.amount, &v.currency));
            if p.price.is_some() && price.is_none() {
                hidden_prices += 1;
            }
            let variants: Vec<VariantView> = p
                .variants
                .iter()
                .map(|v| {
                    let price = v
                        .shown_price()
                        .map(|x| format_price(&x.amount, &x.currency));
                    if v.price.is_some() && price.is_none() {
                        hidden_prices += 1;
                    }
                    VariantView {
                        name: v.name.value.clone(),
                        price,
                        sold_out: v.available.as_ref().is_some_and(|a| !a.value),
                    }
                })
                .collect();
            let mut variant_prices: Vec<&str> =
                variants.iter().filter_map(|v| v.price.as_deref()).collect();
            variant_prices.sort_unstable();
            variant_prices.dedup();
            let price = match price {
                Some(p) if variant_prices.len() > 1 => Some(format!("from {p}")),
                other => other,
            };
            // Every shown price is a snapshot: date the note by the oldest read among
            // the verified prices on the page, the product's own or an option's.
            let price_note = p
                .price
                .iter()
                .chain(p.variants.iter().filter_map(|v| v.price.as_ref()))
                .filter(|f| f.verified)
                .filter_map(|f| profile.sources.get(&f.source))
                .map(|s| s.fetched.as_str())
                .min()
                .and_then(day_text)
                .map(|day| {
                    format!("Prices last checked on {day}. Confirm the current price on the store.")
                });
            ProductView {
                name: p.name.value.clone(),
                price,
                image_paths: p
                    .images
                    .iter()
                    .map(|f| folder.join(&f.value).to_string_lossy().into_owned())
                    .collect(),
                url: p.url.as_ref().map(|u| u.value.clone()),
                description: p.description.as_ref().map(|d| d.value.clone()),
                sold_out: p.available.as_ref().is_some_and(|a| !a.value),
                product_type: p.product_type.as_ref().map(|t| t.value.clone()),
                variants,
                price_note,
            }
        })
        .collect::<Vec<_>>();
    let product_groups = product_groups(&products);
    BusinessView {
        id: profile.id.clone(),
        name: profile.name.value.clone(),
        tagline: profile.tagline.as_ref().map(|f| f.value.clone()),
        description: profile.description.as_ref().map(|f| f.value.clone()),
        category: category_name(profile.category).into(),
        primary_color: colour(&profile.branding.primary),
        accent_color: colour(&profile.branding.accent),
        brand: profile
            .branding
            .primary
            .as_ref()
            .or(profile.branding.accent.as_ref())
            .and_then(|f| parse_hex(&f.value))
            .map(brand_colors),
        heading_face: face(&profile.branding.heading_font),
        body_face: face(&profile.branding.body_font),
        corner_radius: profile.branding.corner_radius.as_ref().map(|f| f.value),
        theme_name: profile.branding.theme.as_ref().map(|f| f.value.clone()),
        logo_path: image(&profile.branding.logo),
        hero_path: image(&profile.branding.hero),
        words: words(profile.category),
        services,
        service_groups: service_groups(&profile.services),
        hidden_prices,
        products,
        product_groups,
        hours: hours(&profile.hours),
        open_spans: open_spans(&profile.hours),
        contact: contact(profile),
        book: book(profile),
        concept_label: concept_label(profile),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(weekday: u8, opens: u32, closes: u32) -> OpenSpan {
        OpenSpan {
            weekday,
            opens,
            closes,
        }
    }

    #[test]
    fn open_status_reads_like_a_sign_on_the_door() {
        // Monday and Wednesday 10:00 to 19:00, Saturday 09:00 to 17:00.
        let week = [span(0, 600, 1140), span(2, 600, 1140), span(5, 540, 1020)];
        let say = |d, m| open_status(&week, d, m).map(|s| (s.open, s.text));
        assert_eq!(say(0, 700), Some((true, "Open until 19:00".into())));
        assert_eq!(say(0, 1100), Some((true, "Closes soon, at 19:00".into())));
        assert_eq!(say(0, 500), Some((false, "Opens at 10:00".into())));
        assert_eq!(
            say(0, 1200),
            Some((false, "Opens Wednesday at 10:00".into()))
        );
        assert_eq!(say(1, 0), Some((false, "Opens tomorrow at 10:00".into())));
        assert_eq!(say(5, 1020), Some((false, "Opens Monday at 10:00".into())));
        assert_eq!(open_status(&[], 0, 700), None);
        // A late night past midnight is still open after 00:00.
        let late = [span(4, 1080, 1560)];
        assert_eq!(
            open_status(&late, 5, 30).map(|s| s.text),
            Some("Open until 02:00".into())
        );
        // A morning and an afternoon that meet are one opening.
        let split = [span(0, 540, 720), span(0, 720, 1020)];
        assert_eq!(
            open_status(&split, 0, 690).map(|s| s.text),
            Some("Open until 17:00".into())
        );
        // A lunch break is a real gap.
        let lunch = [span(0, 540, 720), span(0, 780, 1020)];
        assert_eq!(
            open_status(&lunch, 0, 690).map(|s| s.text),
            Some("Closes soon, at 12:00".into())
        );
        // Every day 00:00 to 24:00, and Sunday night into Monday.
        let always: Vec<_> = (0..7).map(|d| span(d, 0, 1440)).collect();
        assert_eq!(
            open_status(&always, 6, 1430).map(|s| s.text),
            Some("Open 24 hours".into())
        );
        let sunday_late = [span(6, 1200, 1440), span(0, 0, 120)];
        assert_eq!(
            open_status(&sunday_late, 6, 1380).map(|s| s.text),
            Some("Open until 02:00".into())
        );
    }

    #[test]
    fn brand_colours_read_in_light_and_dark() {
        // Near-black, a pale gold and a mid blue: each made readable both ways.
        for colour in [0x171717, 0xC5A66A, 0x3B82F6, 0xFFFFFF, 0x000000] {
            let b = brand_colors(colour);
            assert!(
                contrast(b.light_text, LIGHT_BACKGROUND) >= AA,
                "{colour:06x}"
            );
            assert!(contrast(b.dark_text, DARK_BACKGROUND) >= AA, "{colour:06x}");
            assert!(
                contrast(b.light_solid, b.light_on_solid) >= AA,
                "{colour:06x}"
            );
            assert!(
                contrast(b.dark_solid, b.dark_on_solid) >= AA,
                "{colour:06x}"
            );
        }
        // A colour that already reads is kept as it is.
        assert_eq!(brand_colors(0x171717).light_text, 0x171717);
        assert_eq!(brand_colors(0x171717).light_solid, 0x171717);
    }

    #[test]
    fn prices_durations_and_numbers() {
        assert_eq!(format_price("45.00", "GBP"), "£45.00");
        assert_eq!(format_price("30", "CHF"), "30 CHF");
        assert_eq!(format_duration(90), "1 hr 30 min");
        assert_eq!(format_duration(60), "1 hr");
        assert_eq!(
            tel_url("+44 (0)1506 000 000").as_deref(),
            Some("tel:+441506000000")
        );
        assert_eq!(tel_url("01506 000000").as_deref(), Some("tel:01506000000"));
        assert_eq!(tel_url("call us"), None);
        assert_eq!(parse_hex("#C5A66A"), Some(0xC5A66A));
        assert_eq!(parse_hex("C5A66A"), None);
    }
}
