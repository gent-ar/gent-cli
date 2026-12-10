use crate::{
    claurst_local_runtime::{
        ClaurstLocalRuntimePlan, ClaurstLocalRuntimePlanError, ClaurstLocalRuntimeRequest,
    },
    local_model_provisioning::{
        LocalModelDownloadPlan, LocalModelProvisioner, LocalModelProvisioningError,
        ModelInstallState,
    },
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ClaurstLocalReadiness {
    DownloadRequired {
        plan: LocalModelDownloadPlan,
        downloaded_bytes: u64,
    },
    Ready(Box<ClaurstLocalRuntimePlan>),
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ClaurstLocalReadinessError {
    #[error(transparent)]
    Provisioning(#[from] LocalModelProvisioningError),
    #[error(transparent)]
    RuntimePlan(#[from] ClaurstLocalRuntimePlanError),
}

#[derive(Clone, Debug)]
pub(crate) struct ClaurstLocalReadinessService {
    provisioner: LocalModelProvisioner,
}

impl ClaurstLocalReadinessService {
    #[must_use]
    pub(crate) const fn new(provisioner: LocalModelProvisioner) -> Self {
        Self { provisioner }
    }

    pub(crate) fn assess(
        &self,
        model_id: &str,
        request: ClaurstLocalRuntimeRequest,
        port: u16,
    ) -> Result<ClaurstLocalReadiness, ClaurstLocalReadinessError> {
        let downloaded_bytes = match self.provisioner.state(model_id)? {
            ModelInstallState::NotInstalled => 0,
            ModelInstallState::Downloading { downloaded_bytes } => downloaded_bytes,
            ModelInstallState::Missing => {
                return Err(LocalModelProvisioningError::ModelFileMissing(model_id.into()).into());
            }
            ModelInstallState::Ready { path, llama_server } => {
                let mut request = request;
                request.model_path = path;
                if let Some(llama_server) = llama_server {
                    request.llama_server_executable = llama_server;
                }
                let model = self.provisioner.model(model_id)?;
                return Ok(ClaurstLocalReadiness::Ready(Box::new(
                    ClaurstLocalRuntimePlan::build(request, &model, port)?,
                )));
            }
        };
        Ok(ClaurstLocalReadiness::DownloadRequired {
            plan: self.provisioner.plan(model_id)?,
            downloaded_bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gent_testkit::host_absolute_path;

    use super::{ClaurstLocalReadiness, ClaurstLocalReadinessService};
    use crate::{
        claurst_local_runtime::ClaurstLocalRuntimeRequest, local_model_catalog::LocalModelCatalog,
        local_model_provisioning::LocalModelProvisioner,
    };

    fn request() -> ClaurstLocalRuntimeRequest {
        ClaurstLocalRuntimeRequest {
            claurst_executable: host_absolute_path("/opt/gent/bin/claurst"),
            llama_server_executable: host_absolute_path("/opt/gent/bin/llama-server"),
            model_path: host_absolute_path("/untrusted/model.gguf"),
            claurst_home: host_absolute_path("/opt/gent/claurst"),
            effort: gent_types::AgentChatEffort::Medium,
            mode: gent_types::AgentChatMode::Agent,
            permission_mode: gent_types::PermissionMode::AskEveryTime,
            mcp_servers: Vec::new(),
        }
    }

    fn service() -> (
        tempfile::TempDir,
        ClaurstLocalReadinessService,
        LocalModelProvisioner,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let catalog = LocalModelCatalog::from_json(
            r#"{"models":[{"id":"qwen2-5-coder-7b-instruct-q4-k-m","label":"Model","provider_model_id":"model","files":[{"huggingface_url":"https://huggingface.co/gent/model/resolve/0123456789abcdef0123456789abcdef01234567/model.gguf","local_filename":"model.gguf","size_bytes":5,"sha256":"36bbe50ed96841d10443bcb670d6554f0a34b761be67ec9c4a8ad2c0c44ca42c"}],"context_tokens":8192,"min_memory_bytes":4096,"recommended_memory_bytes":4096,"agent_profile":"full"}]}"#,
        )
        .unwrap();
        let provisioner = LocalModelProvisioner::new(directory.path(), catalog);
        (
            directory,
            ClaurstLocalReadinessService::new(provisioner.clone()),
            provisioner,
        )
    }

    #[test]
    fn missing_or_partial_curated_model_returns_only_its_approved_download_plan() {
        let (_directory, readiness, provisioner) = service();
        let plan = provisioner
            .plan("qwen2-5-coder-7b-instruct-q4-k-m")
            .unwrap();
        assert!(matches!(
            readiness.assess("qwen2-5-coder-7b-instruct-q4-k-m", request(), 18_080).unwrap(),
            ClaurstLocalReadiness::DownloadRequired { downloaded_bytes: 0, plan: actual }
                if actual == plan
        ));
        provisioner.ensure_storage(&plan).unwrap();
        fs::write(&plan.primary().partial_destination, [7_u8; 4]).unwrap();
        assert!(matches!(
            readiness
                .assess("qwen2-5-coder-7b-instruct-q4-k-m", request(), 18_080)
                .unwrap(),
            ClaurstLocalReadiness::DownloadRequired {
                downloaded_bytes: 4,
                ..
            }
        ));
    }

    #[test]
    fn exact_ready_model_produces_a_llama_cpp_plan_with_the_catalog_owned_path() {
        let (_directory, readiness, provisioner) = service();
        let plan = provisioner
            .plan("qwen2-5-coder-7b-instruct-q4-k-m")
            .unwrap();
        provisioner.ensure_storage(&plan).unwrap();
        fs::write(&plan.primary().destination, b"abcde").unwrap();
        let ClaurstLocalReadiness::Ready(runtime) = readiness
            .assess("qwen2-5-coder-7b-instruct-q4-k-m", request(), 18_080)
            .unwrap()
        else {
            panic!("exact local GGUF must be ready");
        };
        assert_eq!(runtime.model_path, plan.primary().destination.clone());
        assert!(
            runtime
                .llama_server
                .arguments
                .contains(&runtime.model_path.display().to_string())
        );
        assert!(
            !runtime.llama_server.arguments.contains(
                &host_absolute_path("/untrusted/model.gguf")
                    .display()
                    .to_string()
            )
        );
    }
}
