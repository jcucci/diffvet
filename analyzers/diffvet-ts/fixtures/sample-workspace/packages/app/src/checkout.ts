import {
  OrderService,
  OrderStatus,
  createOrder,
  type Currency,
  type OrderInput,
} from "@sample/core";

export async function checkout(customerId: string, amount: number, currency: Currency): Promise<string> {
  const payload: OrderInput = { customerId, amount, currency };
  const orderId = await createOrder(payload);
  const service = new OrderService();
  const ok = await service.submitOrder(orderId);
  if (!ok) {
    return `${orderId}:${OrderStatus.Draft}`;
  }
  return `${orderId}:${OrderStatus.Submitted}`;
}
