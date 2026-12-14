use gent_protocol::WireFrame;
use serde_json::Value;

use crate::api::RuntimeApi;

pub(super) async fn command_frame<R: RuntimeApi>(
    runtime: &R,
    raw: Value,
) -> Result<WireFrame, String> {
    match serde_json::from_value::<WireFrame>(raw) {
        Ok(WireFrame::OnboardingRequest) => Ok(WireFrame::Onboarding(runtime.onboarding())),
        Ok(WireFrame::StatusRequest) => super::off_runtime(runtime, |runtime| runtime.status())
            .await
            .map_err(|error| error.to_string())?
            .map(WireFrame::Status),
        Ok(WireFrame::DoctorRequest) => Ok(WireFrame::DoctorReport(runtime.doctor())),
        Ok(WireFrame::DependencyPlanRequest(request)) => {
            Ok(WireFrame::DependencyPlan(runtime.dependency_plan(request)))
        }
        Ok(WireFrame::DependencyActionRequest(request)) => {
            super::off_runtime(runtime, move |runtime| runtime.dependency_action(request))
                .await
                .map_err(|error| error.to_string())?
                .map(WireFrame::DependencyActionResult)
        }
        Ok(WireFrame::DecisionSubmit(command)) => runtime
            .submit_decision(command)
            .map(WireFrame::DecisionSubmission),
        Ok(WireFrame::DecisionRecovery {
            decision_id,
            evidence,
        }) => runtime
            .apply_decision_recovery(decision_id, evidence)
            .map(WireFrame::DecisionSettlement),
        Ok(WireFrame::DecisionEvidence { .. }) => {
            Err("provider decision evidence is restricted to daemon-owned lifecycle inputs".into())
        }
        Ok(WireFrame::PublicRunStart(request)) => runtime
            .start_public_run(request)
            .map(WireFrame::PublicRunResponse),
        Ok(WireFrame::PublicRunResume(request)) => runtime
            .resume_public_run(request)
            .map(WireFrame::PublicRunResponse),
        Ok(WireFrame::PublicRunInterrupt(request)) => runtime
            .interrupt_public_run(request)
            .map(WireFrame::PublicRunResponse),
        Ok(WireFrame::Command(command)) => runtime.submit(command).map(WireFrame::Receipt),
        Ok(WireFrame::Subscribe { after_cursor }) => runtime
            .read_event_page(after_cursor, 64)
            .map(|page| WireFrame::Events { page }),
        Ok(_) | Err(_) => Err("frame is not valid after negotiation".into()),
    }
}
