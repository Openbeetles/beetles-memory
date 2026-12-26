fn main() {
    if let Some(result) = bm_eval_certification::p8_quality::try_run_fixture_runner_session_entry()
    {
        bm_eval_certification::__bin_entry::exit_p8_quality_role(result);
    }
    bm_eval_certification::__bin_entry::run_p8_quality_runner();
}
