//! v1 referential queries: plain lists/sets per entity, optionally scoped to a library,
//! collection, series or read list.

use super::query::{union_of, Query, U3};
use super::ReferentialDao;
use crate::error::Result;
use kmrs_core::model::common::Author;
use std::collections::BTreeSet;
use time::Date;

impl ReferentialDao {
    // region v1: authors

    pub fn find_all_authors_by_name(
        &self,
        search: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<Author>> {
        let mut q = Query::new(
            "SELECT DISTINCT BOOK_METADATA_AUTHOR.NAME, BOOK_METADATA_AUTHOR.ROLE FROM BOOK_METADATA_AUTHOR",
        );
        q.where_contains("BOOK_METADATA_AUTHOR.NAME", search);
        if let Some(ids) = filter_library_ids {
            q.from
                .push_str(" LEFT JOIN BOOK ON BOOK_METADATA_AUTHOR.BOOK_ID = BOOK.ID");
            q.where_in("BOOK.LIBRARY_ID", ids);
        }
        q.order_by(&format!("BOOK_METADATA_AUTHOR.NAME {U3}"));
        self.fetch_authors(q)
    }

    pub fn find_all_authors_by_name_and_library(
        &self,
        search: &str,
        library_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<Author>> {
        let mut q = Query::new(
            "SELECT DISTINCT BOOK_METADATA_AGGREGATION_AUTHOR.NAME, BOOK_METADATA_AGGREGATION_AUTHOR.ROLE \
             FROM BOOK_METADATA_AGGREGATION_AUTHOR LEFT JOIN SERIES ON BOOK_METADATA_AGGREGATION_AUTHOR.SERIES_ID = SERIES.ID",
        );
        q.where_contains("BOOK_METADATA_AGGREGATION_AUTHOR.NAME", search);
        q.where_eq("SERIES.LIBRARY_ID", library_id);
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("BOOK_METADATA_AGGREGATION_AUTHOR.NAME {U3}"));
        self.fetch_authors(q)
    }

    pub fn find_all_authors_by_name_and_collection(
        &self,
        search: &str,
        collection_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<Author>> {
        let mut q = Query::new(
            "SELECT DISTINCT BOOK_METADATA_AGGREGATION_AUTHOR.NAME, BOOK_METADATA_AGGREGATION_AUTHOR.ROLE \
             FROM BOOK_METADATA_AGGREGATION_AUTHOR \
             LEFT JOIN COLLECTION_SERIES ON BOOK_METADATA_AGGREGATION_AUTHOR.SERIES_ID = COLLECTION_SERIES.SERIES_ID",
        );
        if filter_library_ids.is_some() {
            q.from.push_str(
                " LEFT JOIN SERIES ON BOOK_METADATA_AGGREGATION_AUTHOR.SERIES_ID = SERIES.ID",
            );
        }
        q.where_contains("BOOK_METADATA_AGGREGATION_AUTHOR.NAME", search);
        q.where_eq("COLLECTION_SERIES.COLLECTION_ID", collection_id);
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("BOOK_METADATA_AGGREGATION_AUTHOR.NAME {U3}"));
        self.fetch_authors(q)
    }

    pub fn find_all_authors_by_name_and_series(
        &self,
        search: &str,
        series_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<Author>> {
        let mut q = Query::new(
            "SELECT DISTINCT BOOK_METADATA_AGGREGATION_AUTHOR.NAME, BOOK_METADATA_AGGREGATION_AUTHOR.ROLE \
             FROM BOOK_METADATA_AGGREGATION_AUTHOR",
        );
        if filter_library_ids.is_some() {
            q.from.push_str(
                " LEFT JOIN SERIES ON BOOK_METADATA_AGGREGATION_AUTHOR.SERIES_ID = SERIES.ID",
            );
        }
        q.where_contains("BOOK_METADATA_AGGREGATION_AUTHOR.NAME", search);
        q.where_eq("BOOK_METADATA_AGGREGATION_AUTHOR.SERIES_ID", series_id);
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("BOOK_METADATA_AGGREGATION_AUTHOR.NAME {U3}"));
        self.fetch_authors(q)
    }

    pub fn find_all_authors_names_by_name(
        &self,
        search: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q =
            Query::new("SELECT DISTINCT BOOK_METADATA_AUTHOR.NAME FROM BOOK_METADATA_AUTHOR");
        q.where_contains("BOOK_METADATA_AUTHOR.NAME", search);
        if let Some(ids) = filter_library_ids {
            q.from
                .push_str(" LEFT JOIN BOOK ON BOOK_METADATA_AUTHOR.BOOK_ID = BOOK.ID");
            q.where_in("BOOK.LIBRARY_ID", ids);
        }
        q.order_by(&format!("BOOK_METADATA_AUTHOR.NAME {U3}"));
        self.fetch_strings(q)
    }

    pub fn find_all_authors_roles(
        &self,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q =
            Query::new("SELECT DISTINCT BOOK_METADATA_AUTHOR.ROLE FROM BOOK_METADATA_AUTHOR");
        if let Some(ids) = filter_library_ids {
            q.from
                .push_str(" LEFT JOIN BOOK ON BOOK_METADATA_AUTHOR.BOOK_ID = BOOK.ID");
            q.where_in("BOOK.LIBRARY_ID", ids);
        }
        q.order_by("BOOK_METADATA_AUTHOR.ROLE");
        self.fetch_strings(q)
    }

    // endregion

    // region v1: genres

    pub fn find_all_genres(
        &self,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new("SELECT DISTINCT GENRE FROM SERIES_METADATA_GENRE");
        if let Some(ids) = filter_library_ids {
            q.from
                .push_str(" LEFT JOIN SERIES ON SERIES_METADATA_GENRE.SERIES_ID = SERIES.ID");
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("GENRE {U3}"));
        self.fetch_strings(q)
    }

    pub fn find_all_genres_by_libraries(
        &self,
        library_ids: &BTreeSet<String>,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new(
            "SELECT DISTINCT GENRE FROM SERIES_METADATA_GENRE \
             LEFT JOIN SERIES ON SERIES_METADATA_GENRE.SERIES_ID = SERIES.ID",
        );
        q.where_in("SERIES.LIBRARY_ID", library_ids);
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("GENRE {U3}"));
        self.fetch_strings(q)
    }

    pub fn find_all_genres_by_collection(
        &self,
        collection_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new(
            "SELECT DISTINCT GENRE FROM SERIES_METADATA_GENRE \
             LEFT JOIN COLLECTION_SERIES ON SERIES_METADATA_GENRE.SERIES_ID = COLLECTION_SERIES.SERIES_ID",
        );
        if filter_library_ids.is_some() {
            q.from
                .push_str(" LEFT JOIN SERIES ON SERIES_METADATA_GENRE.SERIES_ID = SERIES.ID");
        }
        q.where_eq("COLLECTION_SERIES.COLLECTION_ID", collection_id);
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("GENRE {U3}"));
        self.fetch_strings(q)
    }

    // endregion

    // region v1: series and book tags

    pub fn find_all_series_and_book_tags(
        &self,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut book_branch = Query::new("SELECT BOOK_METADATA_TAG.TAG FROM BOOK_METADATA_TAG");
        let mut series_branch =
            Query::new("SELECT SERIES_METADATA_TAG.TAG FROM SERIES_METADATA_TAG");
        if let Some(ids) = filter_library_ids {
            book_branch
                .from
                .push_str(" LEFT JOIN BOOK ON BOOK_METADATA_TAG.BOOK_ID = BOOK.ID");
            book_branch.where_in("BOOK.LIBRARY_ID", ids);
            series_branch
                .from
                .push_str(" LEFT JOIN SERIES ON SERIES_METADATA_TAG.SERIES_ID = SERIES.ID");
            series_branch.where_in("SERIES.LIBRARY_ID", ids);
        }
        let (sql, params) = union_of(book_branch, series_branch);
        self.fetch_sorted_tags(&sql, params)
    }

    pub fn find_all_series_and_book_tags_by_libraries(
        &self,
        library_ids: &BTreeSet<String>,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut book_branch = Query::new(
            "SELECT BOOK_METADATA_TAG.TAG FROM BOOK_METADATA_TAG \
             LEFT JOIN BOOK ON BOOK_METADATA_TAG.BOOK_ID = BOOK.ID",
        );
        book_branch.where_in("BOOK.LIBRARY_ID", library_ids);
        let mut series_branch = Query::new(
            "SELECT SERIES_METADATA_TAG.TAG FROM SERIES_METADATA_TAG \
             LEFT JOIN SERIES ON SERIES_METADATA_TAG.SERIES_ID = SERIES.ID",
        );
        series_branch.where_in("SERIES.LIBRARY_ID", library_ids);
        if let Some(ids) = filter_library_ids {
            book_branch.where_in("BOOK.LIBRARY_ID", ids);
            series_branch.where_in("SERIES.LIBRARY_ID", ids);
        }
        let (sql, params) = union_of(book_branch, series_branch);
        self.fetch_sorted_tags(&sql, params)
    }

    pub fn find_all_series_and_book_tags_by_collection(
        &self,
        collection_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        // the book side goes through the aggregation table here, not BOOK_METADATA_TAG
        let mut book_branch = Query::new(
            "SELECT BOOK_METADATA_AGGREGATION_TAG.TAG FROM BOOK_METADATA_AGGREGATION_TAG \
             LEFT JOIN SERIES ON BOOK_METADATA_AGGREGATION_TAG.SERIES_ID = SERIES.ID \
             LEFT JOIN COLLECTION_SERIES ON BOOK_METADATA_AGGREGATION_TAG.SERIES_ID = COLLECTION_SERIES.SERIES_ID",
        );
        book_branch.where_eq("COLLECTION_SERIES.COLLECTION_ID", collection_id);
        let mut series_branch = Query::new(
            "SELECT SERIES_METADATA_TAG.TAG FROM SERIES_METADATA_TAG \
             LEFT JOIN COLLECTION_SERIES ON SERIES_METADATA_TAG.SERIES_ID = COLLECTION_SERIES.SERIES_ID \
             LEFT JOIN SERIES ON SERIES_METADATA_TAG.SERIES_ID = SERIES.ID",
        );
        series_branch.where_eq("COLLECTION_SERIES.COLLECTION_ID", collection_id);
        if let Some(ids) = filter_library_ids {
            book_branch.where_in("SERIES.LIBRARY_ID", ids);
            series_branch.where_in("SERIES.LIBRARY_ID", ids);
        }
        let (sql, params) = union_of(book_branch, series_branch);
        self.fetch_sorted_tags(&sql, params)
    }

    // endregion

    // region v1: series tags

    pub fn find_all_series_tags(
        &self,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new("SELECT TAG FROM SERIES_METADATA_TAG");
        if let Some(ids) = filter_library_ids {
            q.from
                .push_str(" LEFT JOIN SERIES ON SERIES_METADATA_TAG.SERIES_ID = SERIES.ID");
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("TAG {U3}"));
        self.fetch_strings_dedup(q)
    }

    pub fn find_all_series_tags_by_library(
        &self,
        library_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new(
            "SELECT TAG FROM SERIES_METADATA_TAG \
             LEFT JOIN SERIES ON SERIES_METADATA_TAG.SERIES_ID = SERIES.ID",
        );
        q.where_eq("SERIES.LIBRARY_ID", library_id);
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("TAG {U3}"));
        self.fetch_strings_dedup(q)
    }

    pub fn find_all_series_tags_by_collection(
        &self,
        collection_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new(
            "SELECT TAG FROM SERIES_METADATA_TAG \
             LEFT JOIN COLLECTION_SERIES ON SERIES_METADATA_TAG.SERIES_ID = COLLECTION_SERIES.SERIES_ID",
        );
        if filter_library_ids.is_some() {
            q.from
                .push_str(" LEFT JOIN SERIES ON SERIES_METADATA_TAG.SERIES_ID = SERIES.ID");
        }
        q.where_eq("COLLECTION_SERIES.COLLECTION_ID", collection_id);
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("TAG {U3}"));
        self.fetch_strings_dedup(q)
    }

    // endregion

    // region v1: book tags

    pub fn find_all_book_tags(
        &self,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new("SELECT TAG FROM BOOK_METADATA_TAG");
        if let Some(ids) = filter_library_ids {
            q.from
                .push_str(" LEFT JOIN BOOK ON BOOK_METADATA_TAG.BOOK_ID = BOOK.ID");
            q.where_in("BOOK.LIBRARY_ID", ids);
        }
        q.order_by(&format!("TAG {U3}"));
        self.fetch_strings_dedup(q)
    }

    pub fn find_all_book_tags_by_series(
        &self,
        series_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new(
            "SELECT TAG FROM BOOK_METADATA_TAG \
             LEFT JOIN BOOK ON BOOK_METADATA_TAG.BOOK_ID = BOOK.ID",
        );
        q.where_eq("BOOK.SERIES_ID", series_id);
        if let Some(ids) = filter_library_ids {
            q.where_in("BOOK.LIBRARY_ID", ids);
        }
        q.order_by(&format!("TAG {U3}"));
        self.fetch_strings_dedup(q)
    }

    pub fn find_all_book_tags_by_readlist(
        &self,
        readlist_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new(
            "SELECT TAG FROM BOOK_METADATA_TAG \
             LEFT JOIN BOOK ON BOOK_METADATA_TAG.BOOK_ID = BOOK.ID \
             LEFT JOIN READLIST_BOOK ON BOOK_METADATA_TAG.BOOK_ID = READLIST_BOOK.BOOK_ID",
        );
        q.where_eq("READLIST_BOOK.READLIST_ID", readlist_id);
        if let Some(ids) = filter_library_ids {
            q.where_in("BOOK.LIBRARY_ID", ids);
        }
        q.order_by(&format!("TAG {U3}"));
        self.fetch_strings_dedup(q)
    }

    // endregion

    // region v1: languages

    pub fn find_all_languages(
        &self,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new("SELECT DISTINCT LANGUAGE FROM SERIES_METADATA");
        if let Some(ids) = filter_library_ids {
            q.from
                .push_str(" LEFT JOIN SERIES ON SERIES_METADATA.SERIES_ID = SERIES.ID");
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.where_raw("LANGUAGE <> ''");
        q.order_by(&format!("LANGUAGE {U3}"));
        self.fetch_strings(q)
    }

    pub fn find_all_languages_by_libraries(
        &self,
        library_ids: &BTreeSet<String>,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new(
            "SELECT DISTINCT LANGUAGE FROM SERIES_METADATA \
             LEFT JOIN SERIES ON SERIES_METADATA.SERIES_ID = SERIES.ID",
        );
        q.where_raw("LANGUAGE <> ''");
        q.where_in("SERIES.LIBRARY_ID", library_ids);
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("LANGUAGE {U3}"));
        self.fetch_strings(q)
    }

    pub fn find_all_languages_by_collection(
        &self,
        collection_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new(
            "SELECT DISTINCT LANGUAGE FROM SERIES_METADATA \
             LEFT JOIN COLLECTION_SERIES ON SERIES_METADATA.SERIES_ID = COLLECTION_SERIES.SERIES_ID",
        );
        if filter_library_ids.is_some() {
            q.from
                .push_str(" LEFT JOIN SERIES ON SERIES_METADATA.SERIES_ID = SERIES.ID");
        }
        q.where_raw("LANGUAGE <> ''");
        q.where_eq("COLLECTION_SERIES.COLLECTION_ID", collection_id);
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("LANGUAGE {U3}"));
        self.fetch_strings(q)
    }

    // endregion

    // region v1: publishers

    pub fn find_all_publishers(
        &self,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new("SELECT DISTINCT PUBLISHER FROM SERIES_METADATA");
        if let Some(ids) = filter_library_ids {
            q.from
                .push_str(" LEFT JOIN SERIES ON SERIES_METADATA.SERIES_ID = SERIES.ID");
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.where_raw("PUBLISHER <> ''");
        q.order_by(&format!("PUBLISHER {U3}"));
        self.fetch_strings(q)
    }

    pub fn find_all_publishers_by_libraries(
        &self,
        library_ids: &BTreeSet<String>,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new(
            "SELECT DISTINCT PUBLISHER FROM SERIES_METADATA \
             LEFT JOIN SERIES ON SERIES_METADATA.SERIES_ID = SERIES.ID",
        );
        q.where_raw("PUBLISHER <> ''");
        q.where_in("SERIES.LIBRARY_ID", library_ids);
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("PUBLISHER {U3}"));
        self.fetch_strings(q)
    }

    pub fn find_all_publishers_by_collection(
        &self,
        collection_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new(
            "SELECT DISTINCT PUBLISHER FROM SERIES_METADATA \
             LEFT JOIN COLLECTION_SERIES ON SERIES_METADATA.SERIES_ID = COLLECTION_SERIES.SERIES_ID",
        );
        if filter_library_ids.is_some() {
            q.from
                .push_str(" LEFT JOIN SERIES ON SERIES_METADATA.SERIES_ID = SERIES.ID");
        }
        q.where_raw("PUBLISHER <> ''");
        q.where_eq("COLLECTION_SERIES.COLLECTION_ID", collection_id);
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("PUBLISHER {U3}"));
        self.fetch_strings(q)
    }

    // endregion

    // region v1: age ratings

    pub fn find_all_age_ratings(
        &self,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<Option<i32>>> {
        let mut q = Query::new("SELECT DISTINCT AGE_RATING FROM SERIES_METADATA");
        if let Some(ids) = filter_library_ids {
            q.from
                .push_str(" LEFT JOIN SERIES ON SERIES_METADATA.SERIES_ID = SERIES.ID");
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by("AGE_RATING");
        self.fetch_ints(q)
    }

    pub fn find_all_age_ratings_by_libraries(
        &self,
        library_ids: &BTreeSet<String>,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<Option<i32>>> {
        let mut q = Query::new(
            "SELECT DISTINCT AGE_RATING FROM SERIES_METADATA \
             LEFT JOIN SERIES ON SERIES_METADATA.SERIES_ID = SERIES.ID",
        );
        q.where_in("SERIES.LIBRARY_ID", library_ids);
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by("AGE_RATING");
        self.fetch_ints(q)
    }

    pub fn find_all_age_ratings_by_collection(
        &self,
        collection_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<Option<i32>>> {
        let mut q = Query::new(
            "SELECT DISTINCT AGE_RATING FROM SERIES_METADATA \
             LEFT JOIN COLLECTION_SERIES ON SERIES_METADATA.SERIES_ID = COLLECTION_SERIES.SERIES_ID",
        );
        if filter_library_ids.is_some() {
            q.from
                .push_str(" LEFT JOIN SERIES ON SERIES_METADATA.SERIES_ID = SERIES.ID");
        }
        q.where_eq("COLLECTION_SERIES.COLLECTION_ID", collection_id);
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by("AGE_RATING");
        self.fetch_ints(q)
    }

    // endregion

    // region v1: series release dates

    pub fn find_all_series_release_dates(
        &self,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<Date>> {
        let mut q = Query::new("SELECT DISTINCT RELEASE_DATE FROM BOOK_METADATA_AGGREGATION");
        if let Some(ids) = filter_library_ids {
            q.from
                .push_str(" LEFT JOIN SERIES ON BOOK_METADATA_AGGREGATION.SERIES_ID = SERIES.ID");
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.where_raw("RELEASE_DATE IS NOT NULL");
        q.order_by("RELEASE_DATE DESC");
        self.fetch_dates(q)
    }

    pub fn find_all_series_release_dates_by_libraries(
        &self,
        library_ids: &BTreeSet<String>,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<Date>> {
        let mut q = Query::new(
            "SELECT DISTINCT RELEASE_DATE FROM BOOK_METADATA_AGGREGATION \
             LEFT JOIN SERIES ON BOOK_METADATA_AGGREGATION.SERIES_ID = SERIES.ID",
        );
        q.where_in("SERIES.LIBRARY_ID", library_ids);
        q.where_raw("RELEASE_DATE IS NOT NULL");
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by("RELEASE_DATE DESC");
        self.fetch_dates(q)
    }

    pub fn find_all_series_release_dates_by_collection(
        &self,
        collection_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<Date>> {
        let mut q = Query::new(
            "SELECT DISTINCT RELEASE_DATE FROM BOOK_METADATA_AGGREGATION \
             LEFT JOIN COLLECTION_SERIES ON BOOK_METADATA_AGGREGATION.SERIES_ID = COLLECTION_SERIES.SERIES_ID",
        );
        if filter_library_ids.is_some() {
            q.from
                .push_str(" LEFT JOIN SERIES ON BOOK_METADATA_AGGREGATION.SERIES_ID = SERIES.ID");
        }
        q.where_eq("COLLECTION_SERIES.COLLECTION_ID", collection_id);
        q.where_raw("RELEASE_DATE IS NOT NULL");
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by("RELEASE_DATE DESC");
        self.fetch_dates(q)
    }

    // endregion

    // region v1: sharing labels

    pub fn find_all_sharing_labels(
        &self,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new("SELECT DISTINCT LABEL FROM SERIES_METADATA_SHARING");
        if let Some(ids) = filter_library_ids {
            q.from
                .push_str(" LEFT JOIN SERIES ON SERIES_METADATA_SHARING.SERIES_ID = SERIES.ID");
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("LABEL {U3}"));
        self.fetch_strings(q)
    }

    pub fn find_all_sharing_labels_by_libraries(
        &self,
        library_ids: &BTreeSet<String>,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new(
            "SELECT DISTINCT LABEL FROM SERIES_METADATA_SHARING \
             LEFT JOIN SERIES ON SERIES_METADATA_SHARING.SERIES_ID = SERIES.ID",
        );
        q.where_in("SERIES.LIBRARY_ID", library_ids);
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("LABEL {U3}"));
        self.fetch_strings(q)
    }

    pub fn find_all_sharing_labels_by_collection(
        &self,
        collection_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let mut q = Query::new(
            "SELECT DISTINCT LABEL FROM SERIES_METADATA_SHARING \
             LEFT JOIN COLLECTION_SERIES ON SERIES_METADATA_SHARING.SERIES_ID = COLLECTION_SERIES.SERIES_ID",
        );
        if filter_library_ids.is_some() {
            q.from
                .push_str(" LEFT JOIN SERIES ON SERIES_METADATA_SHARING.SERIES_ID = SERIES.ID");
        }
        q.where_eq("COLLECTION_SERIES.COLLECTION_ID", collection_id);
        if let Some(ids) = filter_library_ids {
            q.where_in("SERIES.LIBRARY_ID", ids);
        }
        q.order_by(&format!("LABEL {U3}"));
        self.fetch_strings(q)
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::*;
    use super::*;

    #[test]
    fn v1_authors() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());

        let all = dao.find_all_authors_by_name("", None).unwrap();
        assert_eq!(
            all,
            vec![
                Author::new("Miura", "writer"),
                Author::new("Stan", "writer")
            ]
        );

        let filtered = dao.find_all_authors_by_name("miu", None).unwrap();
        assert_eq!(filtered, vec![Author::new("Miura", "writer")]);

        // author names are normalized on construction (trim + lowercase role)
        exec(&db, "INSERT INTO BOOK_METADATA_AUTHOR (BOOK_ID, NAME, ROLE) VALUES ('b2', '  X  ', 'ARTIST')", []);
        let all = dao.find_all_authors_by_name("", None).unwrap();
        assert!(all.contains(&Author::new("X", "ARTIST")));

        // by library: aggregated authors of that library's series
        let by_lib = dao
            .find_all_authors_by_name_and_library("", "l1", None)
            .unwrap();
        assert_eq!(by_lib, vec![Author::new("Miura", "writer")]);

        // by collection
        let by_col = dao
            .find_all_authors_by_name_and_collection("", "c1", None)
            .unwrap();
        assert_eq!(by_col, vec![Author::new("Miura", "writer")]);

        // by series
        let by_series = dao
            .find_all_authors_by_name_and_series("", "s2", None)
            .unwrap();
        assert_eq!(by_series, vec![Author::new("Stan", "writer")]);

        // authorized-library filter: l2 only sees its own authors
        let l2 = ids(&["l2"]);
        let all = dao.find_all_authors_by_name("", Some(&l2)).unwrap();
        assert_eq!(all, vec![Author::new("Stan", "writer")]);
        let by_lib = dao
            .find_all_authors_by_name_and_library("", "l1", Some(&l2))
            .unwrap();
        assert!(by_lib.is_empty());
        let by_col = dao
            .find_all_authors_by_name_and_collection("", "c1", Some(&l2))
            .unwrap();
        assert!(by_col.is_empty());
        let by_series = dao
            .find_all_authors_by_name_and_series("", "s1", Some(&l2))
            .unwrap();
        assert!(by_series.is_empty());
    }

    #[test]
    fn v1_authors_names_and_roles() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());

        let names = dao.find_all_authors_names_by_name("", None).unwrap();
        assert_eq!(names, vec!["Miura", "Stan"]);
        let names = dao.find_all_authors_names_by_name("sta", None).unwrap();
        assert_eq!(names, vec!["Stan"]);
        let l1 = ids(&["l1"]);
        let names = dao.find_all_authors_names_by_name("", Some(&l1)).unwrap();
        assert_eq!(names, vec!["Miura"]);

        exec(
            &db,
            "INSERT INTO BOOK_METADATA_AUTHOR (BOOK_ID, NAME, ROLE) VALUES ('b2', 'Y', 'artist')",
            [],
        );
        let roles = dao.find_all_authors_roles(None).unwrap();
        assert_eq!(roles, vec!["artist", "writer"]);
        let roles = dao.find_all_authors_roles(Some(&l1)).unwrap();
        assert_eq!(roles, vec!["artist", "writer"]);
        let l2 = ids(&["l2"]);
        let roles = dao.find_all_authors_roles(Some(&l2)).unwrap();
        assert_eq!(roles, vec!["writer"]);
    }

    #[test]
    fn v1_genres() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());

        assert_eq!(dao.find_all_genres(None).unwrap(), vec!["action", "drama"]);
        assert_eq!(
            dao.find_all_genres_by_libraries(&ids(&["l1"]), None)
                .unwrap(),
            vec!["action"]
        );
        assert_eq!(
            dao.find_all_genres_by_collection("c1", None).unwrap(),
            vec!["action"]
        );
        let l2 = ids(&["l2"]);
        assert_eq!(dao.find_all_genres(Some(&l2)).unwrap(), vec!["drama"]);
        assert!(dao
            .find_all_genres_by_collection("c1", Some(&l2))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn v1_series_and_book_tags() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());

        // union of book tags and series tags, sorted by stripAccents+lowercase
        assert_eq!(
            dao.find_all_series_and_book_tags(None).unwrap(),
            vec!["bt1", "bt2", "st1", "st2"]
        );
        assert_eq!(
            dao.find_all_series_and_book_tags_by_libraries(&ids(&["l1"]), None)
                .unwrap(),
            vec!["bt1", "st1"]
        );
        // by collection: book side goes through the aggregation tag table
        assert_eq!(
            dao.find_all_series_and_book_tags_by_collection("c1", None)
                .unwrap(),
            vec!["bt1", "st1"]
        );
        let l2 = ids(&["l2"]);
        assert_eq!(
            dao.find_all_series_and_book_tags(Some(&l2)).unwrap(),
            vec!["bt2", "st2"]
        );
    }

    #[test]
    fn v1_series_tags() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());

        assert_eq!(dao.find_all_series_tags(None).unwrap(), vec!["st1", "st2"]);
        assert_eq!(
            dao.find_all_series_tags_by_library("l1", None).unwrap(),
            vec!["st1"]
        );
        assert_eq!(
            dao.find_all_series_tags_by_collection("c1", None).unwrap(),
            vec!["st1"]
        );
        let l2 = ids(&["l2"]);
        assert_eq!(dao.find_all_series_tags(Some(&l2)).unwrap(), vec!["st2"]);
    }

    #[test]
    fn v1_book_tags() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());

        assert_eq!(dao.find_all_book_tags(None).unwrap(), vec!["bt1", "bt2"]);
        assert_eq!(
            dao.find_all_book_tags_by_series("s1", None).unwrap(),
            vec!["bt1"]
        );
        // readlist r1 contains b1 and b3: both tags
        assert_eq!(
            dao.find_all_book_tags_by_readlist("r1", None).unwrap(),
            vec!["bt1", "bt2"]
        );
        let l1 = ids(&["l1"]);
        assert_eq!(
            dao.find_all_book_tags_by_readlist("r1", Some(&l1)).unwrap(),
            vec!["bt1"]
        );
        assert_eq!(dao.find_all_book_tags(Some(&l1)).unwrap(), vec!["bt1"]);
    }

    #[test]
    fn v1_languages() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());

        assert_eq!(dao.find_all_languages(None).unwrap(), vec!["en", "ja"]);
        assert_eq!(
            dao.find_all_languages_by_libraries(&ids(&["l2"]), None)
                .unwrap(),
            vec!["ja"]
        );
        assert_eq!(
            dao.find_all_languages_by_collection("c1", None).unwrap(),
            vec!["en"]
        );
        let l2 = ids(&["l2"]);
        assert_eq!(dao.find_all_languages(Some(&l2)).unwrap(), vec!["ja"]);
    }

    #[test]
    fn v1_publishers() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());

        assert_eq!(dao.find_all_publishers(None).unwrap(), vec!["P1", "P2"]);
        assert_eq!(
            dao.find_all_publishers_by_libraries(&ids(&["l2"]), None)
                .unwrap(),
            vec!["P2"]
        );
        assert_eq!(
            dao.find_all_publishers_by_collection("c1", None).unwrap(),
            vec!["P1"]
        );
        let l2 = ids(&["l2"]);
        assert_eq!(dao.find_all_publishers(Some(&l2)).unwrap(), vec!["P2"]);
    }

    #[test]
    fn v1_age_ratings() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());

        // NULL sorts first, and is kept as-is (the v1 controller maps it to "None")
        assert_eq!(
            dao.find_all_age_ratings(None).unwrap(),
            vec![None, Some(18)]
        );
        assert_eq!(
            dao.find_all_age_ratings_by_libraries(&ids(&["l1"]), None)
                .unwrap(),
            vec![Some(18)]
        );
        assert_eq!(
            dao.find_all_age_ratings_by_collection("c1", None).unwrap(),
            vec![Some(18)]
        );
    }

    #[test]
    fn v1_series_release_dates() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());

        let dates = dao.find_all_series_release_dates(None).unwrap();
        assert_eq!(
            dates,
            vec![
                kmrs_core::time_codec::parse_date("2023-07-01").unwrap(),
                kmrs_core::time_codec::parse_date("2021-06-01").unwrap(),
            ]
        );
        assert_eq!(
            dao.find_all_series_release_dates_by_libraries(&ids(&["l1"]), None)
                .unwrap(),
            vec![kmrs_core::time_codec::parse_date("2021-06-01").unwrap()]
        );
        assert_eq!(
            dao.find_all_series_release_dates_by_collection("c1", None)
                .unwrap(),
            vec![kmrs_core::time_codec::parse_date("2021-06-01").unwrap()]
        );
    }

    #[test]
    fn v1_sharing_labels() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());

        assert_eq!(
            dao.find_all_sharing_labels(None).unwrap(),
            vec!["adult", "kid"]
        );
        assert_eq!(
            dao.find_all_sharing_labels_by_libraries(&ids(&["l1"]), None)
                .unwrap(),
            vec!["kid"]
        );
        assert_eq!(
            dao.find_all_sharing_labels_by_collection("c1", None)
                .unwrap(),
            vec!["kid"]
        );
    }
}
