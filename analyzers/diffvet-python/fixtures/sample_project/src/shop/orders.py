"""Order service public API module."""

from __future__ import annotations

__all__ = ["OrderService", "create_order", "format_receipt"]


def create_order(customer_id: str, amount_cents: int, currency: str = "USD") -> str:
    return f"{customer_id}:{amount_cents}:{currency}"


def format_receipt(order_id: str) -> str:
    return f"Receipt #{order_id}"


class OrderService:
    def __init__(self, region: str = "us-east") -> None:
        self.region = region

    def submit(self, order_id: str, retries: int = 3) -> bool:
        return bool(order_id) and retries >= 0
