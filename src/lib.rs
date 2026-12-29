pub mod app;
pub mod connectors;
pub mod describe;
pub mod error;
pub mod files;
pub mod kafka_connect;
pub mod report;
pub mod smt;
#[cfg(feature = "sync")]
pub mod sync;
pub mod terraform;
pub mod terraform_json;
pub mod types;
pub mod validation;

pub use error::ConnectUtilError;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_creation() {
        let error = ConnectUtilError::Config("test error".to_string());
        assert!(error.to_string().contains("test error"));
    }
}
