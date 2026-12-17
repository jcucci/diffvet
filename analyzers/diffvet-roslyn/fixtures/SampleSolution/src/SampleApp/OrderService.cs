namespace SampleApp;

public sealed record OrderReceipt(string OrderId, decimal Total);

public class OrderService
{
    public OrderReceipt CreateOrder(string customerId, decimal amount)
    {
        if (string.IsNullOrWhiteSpace(customerId))
        {
            throw new ArgumentException("Customer ID is required.", nameof(customerId));
        }

        return new OrderReceipt($"{customerId}-001", amount);
    }

    public decimal CalculateDiscount(decimal amount) => amount >= 100m ? amount * 0.1m : 0m;
}
