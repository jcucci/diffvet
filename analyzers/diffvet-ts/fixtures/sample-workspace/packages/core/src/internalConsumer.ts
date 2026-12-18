import { OrderService, createOrder, type OrderInput } from "./order.js";

export async function runCoreSmoke(customerId: string): Promise<string> {
  const input: OrderInput = { customerId, amount: 42 };
  const id = await createOrder(input);
  const service = new OrderService();
  await service.submitOrder(id);
  return service.formatLabel(id);
}
