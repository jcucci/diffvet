impl Builder {
    pub fn build(
        alpha: usize,
        beta: usize,
        gamma: bool,
    ) -> Self {
        let mut items = Vec::new();
        if gamma {
            items.push(alpha + beta);
        }
        Self { items }
    }
}
