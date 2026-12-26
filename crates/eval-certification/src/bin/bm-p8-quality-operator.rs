#[path = "bm-p8-quality-operator/p8_frozen_quality_policy.rs"]
mod p8_frozen_quality_policy;

fn main() {
    let _policy_anchor = &p8_frozen_quality_policy::P8_FROZEN_QUALITY_POLICY;
    if let Some(result) =
        bm_eval_certification::p8_quality::try_run_fixture_operator_session_entry()
    {
        bm_eval_certification::__bin_entry::exit_p8_quality_role(result);
    }
    bm_eval_certification::__bin_entry::run_p8_quality_operator();
}
