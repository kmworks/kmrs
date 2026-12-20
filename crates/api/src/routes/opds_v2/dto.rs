//! OPDS 2 feed and authentication-document DTOs (`Opds2Dto.kt`, `OpdsAuthDto.kt`) and
//! their Jackson `ZonedDateTime` serialization.

use crate::webpub::{WPLinkDto, WPPublicationDto};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

/// `FeedMetadataDto` is NON_EMPTY; the `page` property itself is `@JsonIgnore` and only
/// surfaces through its derived fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct FeedMetadataDto {
    pub title: String,
    #[serde(rename = "subTitle", skip_serializing_if = "Option::is_none")]
    pub sub_title: Option<String>,
    #[serde(rename = "@type", skip_serializing_if = "Option::is_none")]
    pub type_: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    #[serde(with = "zoned_date_time_opt", skip_serializing_if = "Option::is_none")]
    pub modified: Option<OffsetDateTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "itemsPerPage", skip_serializing_if = "Option::is_none")]
    pub items_per_page: Option<u32>,
    #[serde(rename = "currentPage", skip_serializing_if = "Option::is_none")]
    pub current_page: Option<u32>,
    #[serde(rename = "numberOfItems", skip_serializing_if = "Option::is_none")]
    pub number_of_items: Option<i64>,
}

/// `FeedDto` is NON_EMPTY.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct FeedDto {
    pub metadata: FeedMetadataDto,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<WPLinkDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub navigation: Vec<WPLinkDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facets: Vec<FacetDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<FeedGroupDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub publications: Vec<WPPublicationDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct FeedGroupDto {
    pub metadata: FeedMetadataDto,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<WPLinkDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub navigation: Vec<WPLinkDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub publications: Vec<WPPublicationDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FacetDto {
    pub metadata: FeedMetadataDto,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<WPLinkDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthenticationDocumentDto {
    pub authentication: Vec<AuthenticationFlowDto>,
    pub title: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<WPLinkDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthenticationFlowDto {
    #[serde(rename = "type")]
    pub type_: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<LabelsDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<WPLinkDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabelsDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

/// Jackson `ISO_ZONED_DATE_TIME`: fraction in 3-digit groups when nanos is non-zero,
/// offset rendered as `Z` for UTC or `±HH:MM` otherwise.
mod zoned_date_time_opt {
    use serde::{Deserializer, Serializer};
    use time::OffsetDateTime;

    pub fn serialize<S: Serializer>(
        dt: &Option<OffsetDateTime>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match dt {
            Some(dt) => serializer.serialize_str(&super::format_zoned(dt)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<OffsetDateTime>, D::Error> {
        let s: Option<String> = serde::Deserialize::deserialize(deserializer)?;
        match s {
            Some(s) => {
                OffsetDateTime::parse(&s, &time::format_description::well_known::Iso8601::DEFAULT)
                    .map(Some)
                    .map_err(serde::de::Error::custom)
            }
            None => Ok(None),
        }
    }
}

fn format_zoned(dt: &OffsetDateTime) -> String {
    let nanos = dt.nanosecond();
    let fraction = if nanos == 0 {
        String::new()
    } else {
        let digits = format!("{nanos:09}");
        let trimmed = digits.trim_end_matches('0');
        format!(".{trimmed}")
    };
    let offset = dt.offset();
    let offset_str = if offset.is_utc() {
        "Z".to_string()
    } else {
        let sign = if offset.is_negative() { '-' } else { '+' };
        let total = offset.whole_seconds().abs();
        format!("{sign}{:02}:{:02}", total / 3600, (total % 3600) / 60)
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{fraction}{offset_str}",
        dt.year(),
        dt.month() as u8,
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offset_suffix() -> String {
        let o = kmrs_core::time_codec::system_offset_at(kmrs_core::time_codec::now_utc());
        if o.is_utc() {
            "Z".to_string()
        } else {
            let sign = if o.is_negative() { '-' } else { '+' };
            let total = o.whole_seconds().abs();
            format!("{sign}{:02}:{:02}", total / 3600, (total % 3600) / 60)
        }
    }

    #[test]
    fn zoned_datetime_format() {
        let dt = time::OffsetDateTime::from_unix_timestamp(1577836800).unwrap();
        assert_eq!(format_zoned(&dt), "2020-01-01T00:00:00Z");
        let millis = dt + time::Duration::milliseconds(120);
        assert_eq!(format_zoned(&millis), "2020-01-01T00:00:00.12Z");
        let offset_dt = dt.to_offset(time::UtcOffset::from_hms(8, 0, 0).unwrap());
        assert_eq!(format_zoned(&offset_dt), "2020-01-01T08:00:00+08:00");
        assert!(!offset_suffix().is_empty());
    }
}
