impl Ledger {
    /// Debits the account balance.
    pub fn debit(&mut self, amount: u64) -> bool {
        if self.balance < amount {
            return false;
        }
        self.balance -= amount;
        true
    }

    /// Credits the account balance.
    pub fn credit(&mut self, amount: u64) -> bool {
        if amount == 0 {
            return false;
        }
        self.balance += amount;
        true
    }
}
