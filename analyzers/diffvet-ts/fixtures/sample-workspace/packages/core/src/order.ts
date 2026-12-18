export enum OrderStatus {
  Draft = "draft",
  Submitted = "submitted",
  Paid = "paid",
}

export type Currency = "USD" | "EUR" | "GBP";

export interface OrderInput {
  customerId: string;
  amount: number;
  currency?: Currency;
}

export async function createOrder(input: OrderInput, dryRun = false): Promise<string> {
  const prefix = dryRun ? "dry" : "ord";
  return `${prefix}-${input.customerId}-${input.amount}`;
}

export class OrderService {
  public async submitOrder(orderId: string): Promise<boolean> {
    return orderId.length > 0;
  }

  public formatLabel(id: string): string {
    return `ORDER:${id}`;
  }
}

export function formatOrderSummary(
  orderId: string,
  customer: { name: string } | undefined,
): string {
  if (!customer) {
    return `${orderId}: unknown`;
  }
  return `${orderId}: ${customer.name}`;
}
