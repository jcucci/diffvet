"""Shared exception aliases and domain exception hierarchy."""

from __future__ import annotations

AppError = Exception
BroadErrors = (TimeoutError, Exception)


class BillingError(Exception):
    """Base exception for billing workflows."""


class PaymentDeclinedError(BillingError):
    """Raised when a payment processor declines a charge."""
