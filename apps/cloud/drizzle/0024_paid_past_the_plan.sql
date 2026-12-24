ALTER TABLE "checkout_sessions" ADD COLUMN "plan" text;--> statement-breakpoint
ALTER TABLE "storage_accounts" ADD COLUMN "past_bytes" bigint DEFAULT 0 NOT NULL;