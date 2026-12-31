//! A build in parts, for a host that has to build on the thread that plays (docs/DESIGN.md
//! "Hot-swap DSP state migration", In the browser). A build is a future that waits for
//! nothing: it gives way after every [`PART`] of work, and [`go_on`] does the next.

use core::future::{Future, poll_fn};
use core::pin::{Pin, pin};
use core::task::{Context, Poll, Waker};

/// So much is done at a time, in graph nodes built or what takes as long: about 0.15 ms
/// in the browser on an M1 (`tests/sessions/edit_cost.mjs`).
pub(crate) const PART: usize = 4096;

/// So many samples of a buffer are cleared in the time a node takes.
pub(crate) const SAMPLES: usize = 128;

/// The work done since the build last gave way.
#[derive(Default)]
pub(crate) struct Pace(usize);

impl Pace {
    pub async fn spend(&mut self, work: usize) {
        self.0 += work;
        let mut done = self.0 < PART;
        self.0 %= PART;
        poll_fn(|_| if core::mem::replace(&mut done, true) { Poll::Ready(()) } else { Poll::Pending }).await
    }
}

/// Do the next part of `build`; what it made, if that was the last.
pub fn go_on<T>(build: Pin<&mut (impl Future<Output = T> + ?Sized)>) -> Option<T> {
    match build.poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(made) => Some(made),
        Poll::Pending => None,
    }
}

/// All of it.
pub(crate) fn at_once<T>(build: impl Future<Output = T>) -> T {
    let mut build = pin!(build);
    loop {
        if let Some(made) = go_on(build.as_mut()) {
            return made;
        }
    }
}
