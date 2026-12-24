ALTER TABLE "stripe_customers" ADD CONSTRAINT "stripe_customers_named" CHECK ("workspace_id" IS NOT NULL) NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "checkout_sessions" ADD CONSTRAINT "checkout_sessions_named" CHECK ("workspace_id" IS NOT NULL) NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "subscriptions" ADD CONSTRAINT "subscriptions_named" CHECK ("workspace_id" IS NOT NULL) NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "extra_usage_offers" ADD CONSTRAINT "extra_usage_offers_named" CHECK ("workspace_id" IS NOT NULL) NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "credit_ledger" ADD CONSTRAINT "credit_ledger_named" CHECK ("workspace_id" IS NOT NULL) NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "extra_usage_pauses" ADD CONSTRAINT "extra_usage_pauses_named" CHECK ("workspace_id" IS NOT NULL) NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "billing_reversals" ADD CONSTRAINT "billing_reversals_named" CHECK ("workspace_id" IS NOT NULL) NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "credit_ledger" ADD CONSTRAINT "credit_ledger_usage" CHECK ((kind = 'grant') = (usage is null)) NOT VALID;
--> statement-breakpoint
-- alone
ALTER TABLE "stripe_customers" VALIDATE CONSTRAINT "stripe_customers_named";
--> statement-breakpoint
-- alone
ALTER TABLE "checkout_sessions" VALIDATE CONSTRAINT "checkout_sessions_named";
--> statement-breakpoint
-- alone
ALTER TABLE "subscriptions" VALIDATE CONSTRAINT "subscriptions_named";
--> statement-breakpoint
-- alone
ALTER TABLE "extra_usage_offers" VALIDATE CONSTRAINT "extra_usage_offers_named";
--> statement-breakpoint
-- alone
ALTER TABLE "credit_ledger" VALIDATE CONSTRAINT "credit_ledger_named";
--> statement-breakpoint
-- alone
ALTER TABLE "extra_usage_pauses" VALIDATE CONSTRAINT "extra_usage_pauses_named";
--> statement-breakpoint
-- alone
ALTER TABLE "billing_reversals" VALIDATE CONSTRAINT "billing_reversals_named";
--> statement-breakpoint
-- alone
ALTER TABLE "credit_ledger" VALIDATE CONSTRAINT "credit_ledger_usage";
--> statement-breakpoint
-- then
ALTER TABLE "stripe_customers" ALTER COLUMN "workspace_id" SET NOT NULL;
--> statement-breakpoint
ALTER TABLE "stripe_customers" DROP CONSTRAINT "stripe_customers_named";
--> statement-breakpoint
ALTER TABLE "stripe_customers" DROP CONSTRAINT "stripe_customers_pkey";
--> statement-breakpoint
ALTER TABLE "stripe_customers" ADD CONSTRAINT "stripe_customers_pkey" PRIMARY KEY USING INDEX "stripe_customers_workspace_unique";
--> statement-breakpoint
ALTER TABLE "stripe_customers" ALTER COLUMN "user_id" DROP NOT NULL;
--> statement-breakpoint
DROP TRIGGER "billing_workspace" ON "stripe_customers";
--> statement-breakpoint
ALTER TABLE "stripe_customers" DROP CONSTRAINT "stripe_customers_user_id_user_id_fk";
--> statement-breakpoint
ALTER TABLE "stripe_customers" ADD CONSTRAINT "stripe_customers_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "checkout_sessions" ALTER COLUMN "workspace_id" SET NOT NULL;
--> statement-breakpoint
ALTER TABLE "checkout_sessions" DROP CONSTRAINT "checkout_sessions_named";
--> statement-breakpoint
ALTER TABLE "checkout_sessions" DROP CONSTRAINT "checkout_sessions_pkey";
--> statement-breakpoint
ALTER TABLE "checkout_sessions" ADD CONSTRAINT "checkout_sessions_pkey" PRIMARY KEY USING INDEX "checkout_sessions_workspace_unique";
--> statement-breakpoint
ALTER TABLE "checkout_sessions" ALTER COLUMN "user_id" DROP NOT NULL;
--> statement-breakpoint
DROP TRIGGER "billing_workspace" ON "checkout_sessions";
--> statement-breakpoint
ALTER TABLE "checkout_sessions" DROP CONSTRAINT "checkout_sessions_user_id_user_id_fk";
--> statement-breakpoint
ALTER TABLE "checkout_sessions" ADD CONSTRAINT "checkout_sessions_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "subscriptions" ALTER COLUMN "workspace_id" SET NOT NULL;
--> statement-breakpoint
ALTER TABLE "subscriptions" DROP CONSTRAINT "subscriptions_named";
--> statement-breakpoint
ALTER TABLE "subscriptions" ALTER COLUMN "user_id" DROP NOT NULL;
--> statement-breakpoint
DROP TRIGGER "billing_workspace" ON "subscriptions";
--> statement-breakpoint
ALTER TABLE "subscriptions" DROP CONSTRAINT "subscriptions_user_id_user_id_fk";
--> statement-breakpoint
ALTER TABLE "subscriptions" ADD CONSTRAINT "subscriptions_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "extra_usage_offers" ALTER COLUMN "workspace_id" SET NOT NULL;
--> statement-breakpoint
ALTER TABLE "extra_usage_offers" DROP CONSTRAINT "extra_usage_offers_named";
--> statement-breakpoint
ALTER TABLE "extra_usage_offers" ALTER COLUMN "user_id" DROP NOT NULL;
--> statement-breakpoint
DROP TRIGGER "billing_workspace" ON "extra_usage_offers";
--> statement-breakpoint
ALTER TABLE "extra_usage_offers" DROP CONSTRAINT "extra_usage_offers_user_id_user_id_fk";
--> statement-breakpoint
ALTER TABLE "extra_usage_offers" ADD CONSTRAINT "extra_usage_offers_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "credit_ledger" ALTER COLUMN "workspace_id" SET NOT NULL;
--> statement-breakpoint
ALTER TABLE "credit_ledger" DROP CONSTRAINT "credit_ledger_named";
--> statement-breakpoint
ALTER TABLE "credit_ledger" ALTER COLUMN "user_id" DROP NOT NULL;
--> statement-breakpoint
DROP TRIGGER "billing_workspace" ON "credit_ledger";
--> statement-breakpoint
DROP TRIGGER "credit_usage" ON "credit_ledger";
--> statement-breakpoint
ALTER TABLE "credit_ledger" DROP CONSTRAINT "credit_ledger_user_id_user_id_fk";
--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD CONSTRAINT "credit_ledger_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "extra_usage_pauses" ALTER COLUMN "workspace_id" SET NOT NULL;
--> statement-breakpoint
ALTER TABLE "extra_usage_pauses" DROP CONSTRAINT "extra_usage_pauses_named";
--> statement-breakpoint
ALTER TABLE "extra_usage_pauses" ALTER COLUMN "user_id" DROP NOT NULL;
--> statement-breakpoint
DROP TRIGGER "billing_workspace" ON "extra_usage_pauses";
--> statement-breakpoint
ALTER TABLE "extra_usage_pauses" DROP CONSTRAINT "extra_usage_pauses_user_id_user_id_fk";
--> statement-breakpoint
ALTER TABLE "extra_usage_pauses" ADD CONSTRAINT "extra_usage_pauses_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "billing_reversals" ALTER COLUMN "workspace_id" SET NOT NULL;
--> statement-breakpoint
ALTER TABLE "billing_reversals" DROP CONSTRAINT "billing_reversals_named";
--> statement-breakpoint
ALTER TABLE "billing_reversals" ALTER COLUMN "user_id" DROP NOT NULL;
--> statement-breakpoint
DROP TRIGGER "billing_workspace" ON "billing_reversals";
--> statement-breakpoint
ALTER TABLE "billing_reversals" DROP CONSTRAINT "billing_reversals_user_id_user_id_fk";
--> statement-breakpoint
ALTER TABLE "billing_reversals" ADD CONSTRAINT "billing_reversals_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action NOT VALID;
--> statement-breakpoint
-- alone
ALTER TABLE "stripe_customers" VALIDATE CONSTRAINT "stripe_customers_user_id_user_id_fk";
--> statement-breakpoint
-- alone
ALTER TABLE "checkout_sessions" VALIDATE CONSTRAINT "checkout_sessions_user_id_user_id_fk";
--> statement-breakpoint
-- alone
ALTER TABLE "subscriptions" VALIDATE CONSTRAINT "subscriptions_user_id_user_id_fk";
--> statement-breakpoint
-- alone
ALTER TABLE "extra_usage_offers" VALIDATE CONSTRAINT "extra_usage_offers_user_id_user_id_fk";
--> statement-breakpoint
-- alone
ALTER TABLE "credit_ledger" VALIDATE CONSTRAINT "credit_ledger_user_id_user_id_fk";
--> statement-breakpoint
-- alone
ALTER TABLE "extra_usage_pauses" VALIDATE CONSTRAINT "extra_usage_pauses_user_id_user_id_fk";
--> statement-breakpoint
-- alone
ALTER TABLE "billing_reversals" VALIDATE CONSTRAINT "billing_reversals_user_id_user_id_fk";
--> statement-breakpoint
-- then
DROP FUNCTION "billing_workspace"();
--> statement-breakpoint
DROP FUNCTION "credit_usage"();
