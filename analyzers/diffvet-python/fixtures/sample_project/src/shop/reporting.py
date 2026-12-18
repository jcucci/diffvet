"""Reporting module importing via package re-exports and module aliases."""

from __future__ import annotations

from shop import create_order as make_order
import shop.orders as order_mod


def replay_order(customer_id: str, amount: int) -> str:
    order_id = make_order(customer_id, amount)
    svc = order_mod.OrderService("eu-west")
    svc.submit(order_id)
    return order_mod.format_receipt(order_id)
