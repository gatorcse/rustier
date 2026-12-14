use std::future::Future;
use std::task::{Context, Poll, Waker};

#[allow(dead_code)]
pub(crate) fn block_on_ready<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(out) => out,
        Poll::Pending => panic!("sans-IO block_on_ready received Poll::Pending"),
    }
}
