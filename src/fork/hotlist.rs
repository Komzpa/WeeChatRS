// The final unread count is clamped to u32::MAX. Capping each nonnegative
// contribution at that same limit preserves the result and avoids i64 overflow.
pub(crate) fn bounded_counts(count: impl Fn(usize) -> i64) -> impl Fn(usize) -> i64 {
    move |index| count(index).min(i64::from(u32::MAX))
}
