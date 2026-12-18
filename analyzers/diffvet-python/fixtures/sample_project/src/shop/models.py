"""Domain models for the sample shop fixture."""

from __future__ import annotations

from dataclasses import dataclass


@dataclass
class Customer:
    customer_id: str
    email: str
    tier: str = "free"


def find_customer(customer_id: str) -> Customer | None:
    if not customer_id:
        return None
    return Customer(customer_id=customer_id, email=f"{customer_id}@example.com")
