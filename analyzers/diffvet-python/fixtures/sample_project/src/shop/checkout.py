"""Checkout workflow consuming shop.orders and shop.models."""

from __future__ import annotations

from shop.models import find_customer
from shop.orders import OrderService, create_order


def run_checkout(customer_id: str, total_cents: int) -> bool:
    customer = find_customer(customer_id)
    if customer is None:
        return False
    order_id = create_order(customer.customer_id, total_cents, currency="USD")
    service = OrderService()
    return service.submit(order_id, retries=2)
