CREATE TYPE "public"."credit_pool" AS ENUM('plan', 'extra');--> statement-breakpoint
CREATE TABLE "extra_usage_offers" (
	"session_id" text PRIMARY KEY NOT NULL,
	"user_id" text NOT NULL,
	"price_id" text NOT NULL,
	"credits_per_unit" integer NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE TABLE "extra_usage_pauses" (
	"event_id" text PRIMARY KEY NOT NULL,
	"user_id" text NOT NULL,
	"payment_intent_id" text,
	"reason" text NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"resolved_at" timestamp with time zone,
	"resolved_by" text,
	"resolved_call" text
);
--> statement-breakpoint
ALTER TABLE "credit_ledger" DROP CONSTRAINT "credit_ledger_credits_nonnegative";--> statement-breakpoint
ALTER TABLE "credit_ledger" ALTER COLUMN "period_start" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "credit_ledger" ALTER COLUMN "period_end" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD COLUMN "pool" "credit_pool" DEFAULT 'plan' NOT NULL;--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD COLUMN "extra_nano_usd" bigint DEFAULT 0 NOT NULL;--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD COLUMN "cause" text;--> statement-breakpoint
ALTER TABLE "extra_usage_offers" ADD CONSTRAINT "extra_usage_offers_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "extra_usage_pauses" ADD CONSTRAINT "extra_usage_pauses_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
CREATE INDEX "extra_usage_pauses_user_idx" ON "extra_usage_pauses" USING btree ("user_id");--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD CONSTRAINT "credit_ledger_extra_within" CHECK (extra_nano_usd >= 0);--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD CONSTRAINT "credit_ledger_period" CHECK ((pool = 'extra' and kind = 'grant') or (period_start is not null and period_end is not null));--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD CONSTRAINT "credit_ledger_credits_nonnegative" CHECK (credits >= 0 or (pool = 'extra' and kind = 'grant'));