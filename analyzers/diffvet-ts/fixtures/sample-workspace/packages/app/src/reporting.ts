import { OrderService, OrderStatus } from "@sample/core";

export function describeStatus(status: OrderStatus): string {
  switch (status) {
    case OrderStatus.Draft:
      return "draft";
    case OrderStatus.Submitted:
      return "submitted";
    case OrderStatus.Paid:
      return "paid";
  }
}

export function renderOrderHeader(id: string): string {
  const service = new OrderService();
  return service.formatLabel(id);
}
