impl Account {
    pub fn debit(&mut self, amount: u64) -> bool {
        if self.balance < amount {
            return false;
        }
        self.balance -= amount;
        true
    }

    pub fn credit(&mut self, amount: u64) -> bool {
        if amount == 0 {
            return false;
        }
        self.balance += amount;
        true
    }
}
