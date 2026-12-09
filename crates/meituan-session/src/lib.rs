pub mod matcher;
pub mod model;
pub mod store;

pub use matcher::{domain_matches, is_relevant_domain, path_matches};
pub use model::{
    AUTH_COOKIE_HINTS, AccountPlatform, DEFAULT_LOGIN_URL, DEFAULT_PROFILE_NAME,
    DEFAULT_SUCCESS_PREFIX, LocalSessionValidity, SessionData, StoredCookie, WAIMAI_LOGIN_URL,
    WAIMAI_SUCCESS_PREFIX, validate_http_url,
};
pub use store::{
    ProfileSummary, default_data_dir, default_profile_dir_for, get_active_profile, list_profiles,
    load_session, now_epoch_secs, remove_session, resolve_profile_name, resolve_session_path,
    save_session, set_active_profile, validate_profile_name, validate_session_json,
};
