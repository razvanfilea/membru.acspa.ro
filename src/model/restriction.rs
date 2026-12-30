/// A restriction of one day, for one hour or the whole day when `hour` is `None`
pub struct Restriction {
    pub hour: Option<i64>,
    pub message: String,
    /// Set when it was added by a trainer, for a training
    pub trainer_id: Option<i64>,
}
