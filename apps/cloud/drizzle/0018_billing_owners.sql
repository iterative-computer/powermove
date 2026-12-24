-- Requests keep running while this does. It takes the tables in the order they do (the ledger late, accounts and
-- workspaces last) and gives up before Postgres would break a deadlock by cancelling a request: then nothing has
-- changed, and it is run again.
SET LOCAL lock_timeout = '500ms';--> statement-breakpoint
ALTER TABLE "stripe_customers" ALTER COLUMN "workspace_id" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "checkout_sessions" ALTER COLUMN "workspace_id" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "subscriptions" ALTER COLUMN "workspace_id" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "extra_usage_offers" ALTER COLUMN "workspace_id" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "credit_ledger" ALTER COLUMN "workspace_id" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "extra_usage_pauses" ALTER COLUMN "workspace_id" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "billing_reversals" ALTER COLUMN "workspace_id" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "billing_reversals" DROP CONSTRAINT "billing_reversals_user_id_user_id_fk";--> statement-breakpoint
ALTER TABLE "checkout_sessions" DROP CONSTRAINT "checkout_sessions_user_id_user_id_fk";--> statement-breakpoint
ALTER TABLE "credit_ledger" DROP CONSTRAINT "credit_ledger_user_id_user_id_fk";--> statement-breakpoint
ALTER TABLE "extra_usage_offers" DROP CONSTRAINT "extra_usage_offers_user_id_user_id_fk";--> statement-breakpoint
ALTER TABLE "extra_usage_pauses" DROP CONSTRAINT "extra_usage_pauses_user_id_user_id_fk";--> statement-breakpoint
ALTER TABLE "stripe_customers" DROP CONSTRAINT "stripe_customers_user_id_user_id_fk";--> statement-breakpoint
ALTER TABLE "subscriptions" DROP CONSTRAINT "subscriptions_user_id_user_id_fk";--> statement-breakpoint
DROP INDEX "checkout_sessions_workspace_unique";--> statement-breakpoint
DROP INDEX "stripe_customers_workspace_unique";--> statement-breakpoint
ALTER TABLE "billing_reversals" ALTER COLUMN "user_id" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "checkout_sessions" DROP CONSTRAINT "checkout_sessions_pkey";--> statement-breakpoint
ALTER TABLE "checkout_sessions" ADD PRIMARY KEY ("workspace_id");--> statement-breakpoint
ALTER TABLE "checkout_sessions" ALTER COLUMN "user_id" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "credit_ledger" ALTER COLUMN "user_id" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "extra_usage_offers" ALTER COLUMN "user_id" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "extra_usage_pauses" ALTER COLUMN "user_id" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "stripe_customers" DROP CONSTRAINT "stripe_customers_pkey";--> statement-breakpoint
ALTER TABLE "stripe_customers" ADD PRIMARY KEY ("workspace_id");--> statement-breakpoint
ALTER TABLE "stripe_customers" ALTER COLUMN "user_id" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "subscriptions" ALTER COLUMN "user_id" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "billing_reversals" ADD CONSTRAINT "billing_reversals_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "checkout_sessions" ADD CONSTRAINT "checkout_sessions_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD CONSTRAINT "credit_ledger_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "extra_usage_offers" ADD CONSTRAINT "extra_usage_offers_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "extra_usage_pauses" ADD CONSTRAINT "extra_usage_pauses_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "stripe_customers" ADD CONSTRAINT "stripe_customers_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "subscriptions" ADD CONSTRAINT "subscriptions_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD CONSTRAINT "credit_ledger_usage" CHECK ((kind = 'grant') = (usage is null));--> statement-breakpoint
DROP TRIGGER "billing_workspace" ON "stripe_customers";--> statement-breakpoint
DROP TRIGGER "billing_workspace" ON "subscriptions";--> statement-breakpoint
DROP TRIGGER "billing_workspace" ON "credit_ledger";--> statement-breakpoint
DROP TRIGGER "billing_workspace" ON "extra_usage_pauses";--> statement-breakpoint
DROP TRIGGER "billing_workspace" ON "extra_usage_offers";--> statement-breakpoint
DROP TRIGGER "billing_workspace" ON "billing_reversals";--> statement-breakpoint
DROP TRIGGER "billing_workspace" ON "checkout_sessions";--> statement-breakpoint
DROP TRIGGER "credit_usage" ON "credit_ledger";--> statement-breakpoint
DROP FUNCTION "billing_workspace"();--> statement-breakpoint
DROP FUNCTION "credit_usage"();
