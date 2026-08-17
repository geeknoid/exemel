enum Record<T> {
    Empty,
    Value(T),
    Named { value: String },
    #[xml(skip)]
    Hidden(T),
}
