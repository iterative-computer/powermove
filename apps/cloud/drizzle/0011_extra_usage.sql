CREATE TYPE "public"."credit_pool" AS ENUM('plan', 'extra');--> statement-breakpoint
ALTER TABLE "credit_ledger" ALTER COLUMN "period_start" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "credit_ledger" ALTER COLUMN "period_end" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD COLUMN "pool" "credit_pool" DEFAULT 'plan' NOT NULL;--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD COLUMN "extra_nano_usd" bigint DEFAULT 0 NOT NULL;--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD COLUMN "reversed_credits" integer DEFAULT 0 NOT NULL;--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD CONSTRAINT "credit_ledger_reversed_within" CHECK (reversed_credits >= 0 and reversed_credits <= credits);--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD CONSTRAINT "credit_ledger_extra_within" CHECK (extra_nano_usd >= 0);--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD CONSTRAINT "credit_ledger_period" CHECK ((pool = 'extra' and kind = 'grant') or (period_start is not null and period_end is not null));