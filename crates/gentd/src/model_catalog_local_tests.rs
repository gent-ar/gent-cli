use gent_protocol::LocalModelInstallState;

use super::super::service::ModelCatalogSource;
use super::LocalModelSource;

#[test]
fn a_model_whose_files_no_longer_match_the_catalog_never_fails_the_listing() {
    let root = tempfile::tempdir().unwrap();
    let models = crate::local_model_jobs::tests::models(root.path());
    let source = LocalModelSource {
        models: models.clone(),
    };
    let stale = models.provisioner.plan("qwen3-8b-q4-k-m").unwrap();
    models.provisioner.ensure_storage(&stale).unwrap();
    std::fs::write(&stale.primary().destination, b"an older catalog's file").unwrap();
    let listing = source.load().unwrap();
    assert_eq!(listing.models.len(), models.provisioner.models().len());
    let install = |id: &str| {
        listing
            .models
            .iter()
            .find(|model| model.id == id)
            .unwrap()
            .local
            .as_ref()
            .unwrap()
            .install
            .clone()
    };
    assert_eq!(
        install("qwen3-8b-q4-k-m"),
        LocalModelInstallState::NotInstalled
    );
    assert_eq!(
        install("qwen3-1-7b-q4-k-m"),
        LocalModelInstallState::NotInstalled
    );
}
