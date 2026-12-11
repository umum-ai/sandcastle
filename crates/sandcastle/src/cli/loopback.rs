//! What a command serves the browser on its loopback listener.

use std::future::Future;

/// Serves `app` on `listener` until `done` ends: what it gave.
pub(super) async fn until<T>(
    listener: tokio::net::TcpListener,
    app: axum::Router,
    done: impl Future<Output = T>,
) -> T {
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = stopped.await;
            })
            .into_future(),
    );
    let given = done.await;
    // a graceful end: the connection that brought the redirect sends its page first
    let _ = stop.send(());
    let _ = server.await;
    given
}
