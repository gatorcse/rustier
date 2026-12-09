use std::future::Future;
use std::sync::OnceLock;

fn shared_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("rustier-blocking")
            .build()
            .expect("failed to build shared Tokio runtime for blocking wrappers")
    })
}

/// Runs an async future to completion from synchronous code.
///
/// Uses a shared long-lived Tokio runtime so pooled async I/O clients (such as `FileCache`'s
/// `reqwest::Client`) remain bound to an active runtime across sequential blocking calls.
/// If called from inside an active Tokio runtime, hops to a scoped helper thread to avoid nested
/// `block_on` panics.
pub(crate) fn block_on<F>(fut: F) -> F::Output
where
    F: Future + Send,
    F::Output: Send,
{
    let rt = shared_runtime();
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::scope(|scope| {
            scope
                .spawn(|| rt.block_on(fut))
                .join()
                .expect("blocking helper thread panicked")
        })
    } else {
        rt.block_on(fut)
    }
}
