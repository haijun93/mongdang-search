//! 몽땅검색 색인 서비스(파일명·본문 색인, 파이프 질의). 이름은 원본 앱과 겹치지 않는다(`mongdang-ids`).
pub mod content;
pub mod doctable;
pub mod errlog;
pub mod ingest;
pub mod memtrim;
pub mod install;
pub mod names;
pub mod pipe;
pub mod service;
pub const SERVICE_NAME: &str = mongdang_ids::SERVICE_NAME;
pub const DISPLAY_NAME: &str = mongdang_ids::SERVICE_DISPLAY_NAME;
pub const PIPE_NAME: &str = mongdang_ids::PIPE_NAME;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[cfg(test)]
mod identity_tests {
    /// MONGSPLIT1 B: 서비스·파이프 이름이 원본 HWP_AutoDocFit 색인 서비스와 겹치지 않는다.
    #[test]
    fn service_identity_is_independent() {
        for name in [super::SERVICE_NAME, super::DISPLAY_NAME, super::PIPE_NAME] {
            assert_eq!(mongdang_ids::clashes_with_original(name), None, "{name}");
        }
        assert_eq!(super::PIPE_NAME, mongdang_ids::PIPE_NAME);
        assert_eq!(super::SERVICE_NAME, mongdang_ids::SERVICE_NAME);
    }
}
