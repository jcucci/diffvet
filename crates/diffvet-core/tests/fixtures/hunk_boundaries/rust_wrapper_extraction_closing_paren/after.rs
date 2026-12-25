impl Builder {
    pub fn build(
        alpha: usize,
        beta: usize,
        gamma: bool,
    ) -> Self {
        Self::build_with_mode(alpha, beta, gamma, false)
    }

    pub fn build_with_mode(
        alpha: usize,
        beta: usize,
        gamma: bool,
        strict: bool,
    ) -> Self {
        let mut items = Vec::new();
        if gamma {
            items.push(alpha + beta);
        }
        if strict {
            items.shrink_to_fit();
        }
        Self { items }
    }
}
