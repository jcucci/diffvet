using SampleApp;

namespace SampleApp.Consumer;

public sealed class OrderWorkflow
{
    private readonly OrderService _service = new();

    public string Run(string customerId)
    {
        var receipt = _service.CreateOrder(customerId, 250m);
        return receipt.OrderId;
    }
}
