public sealed class Account
{
    public bool Debit(decimal amount)
    {
        if (amount <= 0)
        {
            return false;
        }
        _balance -= amount;
        return true;
    }

    public bool Credit(decimal amount)
    {
        if (amount <= 0)
        {
            return false;
        }
        _balance += amount;
        return true;
    }
}
