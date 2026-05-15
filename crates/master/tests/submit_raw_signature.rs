//! Compile-time check that submit_test_job_inner_raw exists with the
//! expected signature. The test body is irrelevant — what matters is
//! that the symbol resolves and the return type is JobResult.
#[allow(dead_code)]
fn _signature_check() {
    fn _takes_async<F, T>(_: F)
    where
        F: std::future::Future<Output = anyhow::Result<T>>,
    {
    }
    let _ = |worker_id: &str, amqp_url: &str, image: &str, assert_nfs: bool| {
        _takes_async::<_, overmind::protocol::JobResult>(
            overmind::submit::submit_test_job_inner_raw(worker_id, amqp_url, image, assert_nfs),
        );
    };
}

#[test]
fn submit_test_job_inner_raw_compiles() {
    // The compile-time check above is the assertion.
}
