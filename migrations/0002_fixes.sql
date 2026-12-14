-- Payments can be voided (never deleted) and carry an optional idempotency
-- token from the payment form so a double submit records only one payment.
ALTER TABLE payments ADD COLUMN voided INTEGER NOT NULL DEFAULT 0;
ALTER TABLE payments ADD COLUMN client_token TEXT;
CREATE UNIQUE INDEX payments_client_token ON payments(client_token) WHERE client_token IS NOT NULL;
