namespace SampleApp;

public sealed class CheckoutController
{
    private readonly OrderService _orders;

    public CheckoutController(OrderService orders)
    {
        _orders = orders;
    }

    public OrderReceipt SubmitCheckout(string customerId, decimal amount)
    {
        var discount = _orders.CalculateDiscount(amount);
        return _orders.CreateOrder(customerId, amount - discount);
    }
}
