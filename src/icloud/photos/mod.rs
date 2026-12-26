//! Photos service: discovers libraries and reads their change feeds and
//! records from iCloud's CloudKit-based photos backend.

pub(crate) mod asset;
pub mod cloudkit;
pub(crate) mod enc;
pub(crate) mod feed;
mod library;
pub(crate) mod metadata;
pub mod queries;
pub mod session;
pub(crate) mod smart_folders;
pub mod types;

pub use asset::{PhotoAsset, VersionsMap};
pub use library::PhotoLibrary;
#[cfg(test)]
pub(crate) use library::StubIndexing;
pub(crate) use library::{PRIMARY_ZONE_NAME, is_shared_zone};
pub use session::PhotosSession;

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use crate::icloud::error::ICloudError;
use crate::retry::RetryConfig;

pub struct PhotosService {
    service_root: String,
    session: Box<dyn PhotosSession>,
    params: Arc<HashMap<String, Value>>,
    primary_library: PhotoLibrary,
    retry_config: RetryConfig,
}

impl std::fmt::Debug for PhotosService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhotosService")
            .field("service_root", &self.service_root)
            .field("primary_library", &self.primary_library)
            .finish_non_exhaustive()
    }
}

/// A photo library iCloud lists, before kei opens it.
#[derive(Debug, Clone)]
pub(crate) struct ListedLibrary {
    zone_id: cloudkit::ZoneId,
    library_type: &'static str,
    /// iCloud's error code, when its list has an error for this library.
    error_code: Option<String>,
}

impl ListedLibrary {
    pub(crate) fn name(&self) -> &str {
        &self.zone_id.zone_name
    }

    #[cfg(test)]
    pub(crate) fn named(name: &str) -> Self {
        Self {
            zone_id: cloudkit::ZoneId::named(name),
            library_type: "private",
            error_code: None,
        }
    }
}

/// Whether a CloudKit zone is a photo library.
///
/// `zones/list` also returns share-link bundles (`CMM-{UUID}`) and shared-album
/// zones (`SharedCollection-{UUID}`), which carry no album index.
fn is_photo_library_zone(zone_name: &str) -> bool {
    zone_name == PRIMARY_ZONE_NAME || is_shared_zone(zone_name)
}

impl PhotosService {
    /// Create a new `PhotosService` and open the primary library.
    pub async fn new(
        service_root: String,
        session: Box<dyn PhotosSession>,
        mut params: HashMap<String, Value>,
        retry_config: RetryConfig,
    ) -> Result<Self, ICloudError> {
        params.insert("remapEnums".to_string(), Value::Bool(true));
        params.insert("getCurrentSyncToken".to_string(), Value::Bool(true));

        let params = Arc::new(params);
        let primary_library = PhotoLibrary::new(
            Self::build_service_endpoint(&service_root, "private"),
            Arc::clone(&params),
            session.clone_box(),
            cloudkit::ZoneId::named(PRIMARY_ZONE_NAME),
            retry_config,
        );
        primary_library.check_reachable().await?;

        Ok(Self {
            service_root,
            session,
            params,
            primary_library,
            retry_config,
        })
    }

    /// Compute the service endpoint URL for a given library type.
    pub(crate) fn get_service_endpoint(&self, library_type: &str) -> String {
        Self::build_service_endpoint(&self.service_root, library_type)
    }

    fn build_service_endpoint(service_root: &str, library_type: &str) -> String {
        format!("{service_root}/database/1/com.apple.photos.cloud/production/{library_type}")
    }

    /// The account's own library, which [`Self::new`] opened.
    pub(crate) fn primary_library(&self) -> PhotoLibrary {
        self.primary_library.clone()
    }

    /// Every photo library of the account, the primary one first. A library
    /// iCloud lists with an error is included, so that the error matters only
    /// when that library is selected.
    pub(crate) async fn list_libraries(&self) -> anyhow::Result<Vec<ListedLibrary>> {
        let mut libraries = vec![ListedLibrary {
            zone_id: self.primary_library.zone_id().clone(),
            library_type: "private",
            error_code: None,
        }];
        for library_type in ["private", "shared"] {
            for zone in self.fetch_zone_list(library_type).await? {
                let name = &zone.zone_id.zone_name;
                if zone.deleted.unwrap_or(false) || name == PRIMARY_ZONE_NAME {
                    continue;
                }
                if !is_photo_library_zone(name) {
                    tracing::debug!(zone = %name, "Skipping zone that is not a photo library");
                    continue;
                }
                libraries.push(ListedLibrary {
                    zone_id: zone.zone_id,
                    library_type,
                    error_code: zone.server_error_code,
                });
            }
        }
        Ok(libraries)
    }

    /// Open a library from [`Self::list_libraries`].
    ///
    /// One that iCloud listed with an error is opened without a check. Each
    /// cycle tries to read it, and while it cannot, names the library and
    /// reports the backup as incomplete, as for any library kei cannot read.
    pub(crate) async fn open_library(
        &self,
        listed: &ListedLibrary,
    ) -> anyhow::Result<PhotoLibrary> {
        let name = listed.name();
        if name == PRIMARY_ZONE_NAME {
            return Ok(self.primary_library());
        }
        let library = PhotoLibrary::new(
            self.get_service_endpoint(listed.library_type),
            Arc::clone(&self.params),
            self.session.clone_box(),
            listed.zone_id.clone(),
            self.retry_config,
        );
        if let Some(error_code) = &listed.error_code {
            tracing::warn!(
                zone = %name,
                error_code = %error_code,
                "iCloud reported an error for this library; kei tries to read it anyway"
            );
            return Ok(library);
        }
        library.check_reachable().await.map_err(|error| {
            tracing::debug!(zone = %name, error = %error, "Failed to load library zone");
            anyhow::anyhow!("Could not load iCloud Photos library {name}: {error}")
        })?;
        tracing::debug!(zone = %name, "Loaded library zone");
        Ok(library)
    }

    async fn fetch_zone_list(&self, library_type: &str) -> anyhow::Result<Vec<cloudkit::Zone>> {
        let service_endpoint = self.get_service_endpoint(library_type);
        let url = format!("{service_endpoint}/zones/list");

        let response = session::retry_post(
            self.session.as_ref(),
            &url,
            "{}",
            &[("Content-type", "text/plain")],
            &self.retry_config,
        )
        .await?;

        anyhow::ensure!(
            response.get("zones").is_some_and(Value::is_array),
            "iCloud sent an unreadable list of photo libraries"
        );
        anyhow::ensure!(
            response
                .get("moreComing")
                .is_none_or(|value| value.as_bool() == Some(false))
                && response
                    .get("continuationMarker")
                    .is_none_or(Value::is_null),
            "iCloud sent more photo libraries than kei can read in one list"
        );
        let zone_list: cloudkit::ZoneListResponse =
            serde_json::from_value(response).map_err(|_invalid| {
                anyhow::anyhow!("iCloud sent an unreadable list of photo libraries")
            })?;
        let mut names = std::collections::HashSet::with_capacity(zone_list.zones.len());
        for zone in &zone_list.zones {
            anyhow::ensure!(
                !zone.zone_id.zone_name.trim().is_empty()
                    && names.insert(zone.zone_id.zone_name.as_str()),
                "iCloud listed two photo libraries with the same name, or one without a name"
            );
        }

        Ok(zone_list.zones)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    /// Answers `zones/list` with these entries and says every library but
    /// `unreadable` has finished indexing. Records each request.
    #[derive(Clone, Default)]
    pub(crate) struct Libraries {
        pub(crate) private: Vec<Value>,
        pub(crate) shared: Vec<Value>,
        pub(crate) unreadable: &'static str,
        pub(crate) requests: Arc<Mutex<Vec<(String, Value)>>>,
    }

    #[async_trait::async_trait]
    impl PhotosSession for Libraries {
        async fn post(
            &self,
            url: &str,
            body: String,
            _headers: &[(&str, &str)],
        ) -> Result<Value, session::PhotosRequestError> {
            let body: Value = serde_json::from_str(&body).unwrap();
            let zone = body["zoneID"]["zoneName"].as_str().map(str::to_owned);
            self.requests.lock().unwrap().push((url.to_owned(), body));
            if url.ends_with("/private/zones/list") {
                return Ok(json!({"zones": self.private}));
            }
            if url.ends_with("/shared/zones/list") {
                return Ok(json!({"zones": self.shared}));
            }
            if zone.as_deref() == Some(self.unreadable) {
                return Ok(json!({"records": "not a list"}));
            }
            Ok(json!({"records": [{"fields": {"state": {"value": "FINISHED"}}}]}))
        }

        fn clone_box(&self) -> Box<dyn PhotosSession> {
            Box::new(self.clone())
        }
    }

    impl Libraries {
        pub(crate) async fn service(&self) -> Result<PhotosService, ICloudError> {
            PhotosService::new(
                "https://p00-ckdatabasews.icloud.com".to_string(),
                self.clone_box(),
                HashMap::new(),
                RetryConfig::default(),
            )
            .await
        }
    }

    /// One `zones/list` entry.
    pub(crate) fn zone(name: &str) -> Value {
        json!({"zoneID": {"zoneName": name, "ownerRecordName": "_owner"}})
    }

    /// Opening the primary library takes one request, by name alone, which
    /// iCloud accepts together with positions saved under either form.
    #[tokio::test]
    async fn the_primary_library_is_opened_by_name_with_one_request() {
        let session = Libraries::default();
        let service = session.service().await.unwrap();
        assert_eq!(service.primary_library().zone_name(), PRIMARY_ZONE_NAME);
        let requests = session.requests.lock().unwrap();
        let [(url, body)] = requests.as_slice() else {
            panic!("one request, not {requests:?}");
        };
        assert!(
            url.starts_with(
                "https://p00-ckdatabasews.icloud.com/database/1/com.apple.photos.cloud/production/private/records/query?"
            ),
            "{url}"
        );
        assert_eq!(body["zoneID"], json!({"zoneName": "PrimarySync"}));
    }

    #[tokio::test]
    async fn a_primary_library_kei_cannot_read_stops_startup() {
        let session = Libraries {
            unreadable: PRIMARY_ZONE_NAME,
            ..Libraries::default()
        };
        let error = session.service().await.unwrap_err().to_string();
        assert!(error.starts_with("Could not connect to iCloud"), "{error}");
    }

    /// `PrimarySync` and `SharedSync-{UUID}` are photo libraries. Other
    /// zones, and deleted ones, are not listed; the primary one is listed once.
    #[tokio::test]
    async fn the_list_holds_the_primary_private_and_shared_libraries() {
        let mut gone = zone("SharedSync-GONE");
        gone["deleted"] = json!(true);
        let session = Libraries {
            private: vec![
                zone("PrimarySync"),
                zone("SharedSync-ABCD"),
                gone,
                zone("SharedCollection-254E3E8C"),
                zone("CMM-657AE284"),
                zone("SharedSyncExtra"),
                zone("PrimarySyncExtra"),
            ],
            shared: vec![zone("SharedSync-ONE")],
            ..Libraries::default()
        };
        let listed = session.service().await.unwrap().list_libraries().await;
        let names: Vec<_> = listed
            .unwrap()
            .iter()
            .map(|library| library.name().to_owned())
            .collect();
        assert_eq!(names, ["PrimarySync", "SharedSync-ABCD", "SharedSync-ONE"]);
    }

    #[tokio::test]
    async fn a_listed_library_that_does_not_open_is_named() {
        let session = Libraries {
            shared: vec![zone("SharedSync-ONE")],
            unreadable: "SharedSync-ONE",
            ..Libraries::default()
        };
        let service = session.service().await.unwrap();
        let listed = service.list_libraries().await.unwrap();
        let error = service.open_library(&listed[1]).await.unwrap_err();
        let requests = session.requests.lock().unwrap();
        let (url, body) = requests.last().unwrap();
        assert!(url.contains("/production/shared/records/query?"), "{url}");
        assert_eq!(body["zoneID"]["ownerRecordName"], "_owner");
        assert!(
            error
                .to_string()
                .starts_with("Could not load iCloud Photos library SharedSync-ONE: "),
            "{error}"
        );
    }
}
