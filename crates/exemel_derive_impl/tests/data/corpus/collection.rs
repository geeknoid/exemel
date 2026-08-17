struct Record<T> {
    #[xml(attribute)]
    id: Option<u32>,
    payload: T,
    values: Vec<String>,
}
