#[cfg(debug_assertions)]
pub(crate) fn crash_if(point: &str) {
    if std::env::var("COORD_CRASH").is_ok_and(|value| value == point) {
        // Deliberately skip destructors so the process dies with the transaction in flight.
        std::process::exit(86);
    }
}

#[cfg(not(debug_assertions))]
pub(crate) fn crash_if(_point: &str) {}
