CREATE TYPE "public"."credit_usage" AS ENUM('inference', 'transcription', 'storage', 'render');
--> statement-breakpoint
CREATE FUNCTION "billing_workspace"() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
	IF NEW."workspace_id" IS NULL THEN
		SELECT "id" INTO NEW."workspace_id" FROM "workspaces" WHERE "personal_of" = NEW."user_id";
	END IF;
	RETURN NEW;
END;
$$;
--> statement-breakpoint
CREATE FUNCTION "credit_usage"() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
	IF NEW."usage" IS NULL AND NEW."kind" <> 'grant' THEN
		NEW."usage" := CASE WHEN NEW."model" LIKE 'transcribe/%' THEN 'transcription' ELSE 'inference' END;
	END IF;
	RETURN NEW;
END;
$$;
--> statement-breakpoint
-- then
ALTER TABLE "stripe_customers" ADD COLUMN "workspace_id" uuid;
--> statement-breakpoint
CREATE TRIGGER "billing_workspace" BEFORE INSERT ON "stripe_customers" FOR EACH ROW EXECUTE FUNCTION "billing_workspace"();
--> statement-breakpoint
-- then
ALTER TABLE "checkout_sessions" ADD COLUMN "workspace_id" uuid;
--> statement-breakpoint
CREATE TRIGGER "billing_workspace" BEFORE INSERT ON "checkout_sessions" FOR EACH ROW EXECUTE FUNCTION "billing_workspace"();
--> statement-breakpoint
-- then
ALTER TABLE "subscriptions" ADD COLUMN "workspace_id" uuid;
--> statement-breakpoint
CREATE TRIGGER "billing_workspace" BEFORE INSERT ON "subscriptions" FOR EACH ROW EXECUTE FUNCTION "billing_workspace"();
--> statement-breakpoint
-- then
ALTER TABLE "extra_usage_offers" ADD COLUMN "workspace_id" uuid;
--> statement-breakpoint
CREATE TRIGGER "billing_workspace" BEFORE INSERT ON "extra_usage_offers" FOR EACH ROW EXECUTE FUNCTION "billing_workspace"();
--> statement-breakpoint
-- then
ALTER TABLE "credit_ledger" ADD COLUMN "workspace_id" uuid;
--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD COLUMN "usage" "credit_usage";
--> statement-breakpoint
CREATE TRIGGER "credit_usage" BEFORE INSERT ON "credit_ledger" FOR EACH ROW EXECUTE FUNCTION "credit_usage"();
--> statement-breakpoint
CREATE TRIGGER "billing_workspace" BEFORE INSERT ON "credit_ledger" FOR EACH ROW EXECUTE FUNCTION "billing_workspace"();
--> statement-breakpoint
-- then
ALTER TABLE "extra_usage_pauses" ADD COLUMN "workspace_id" uuid;
--> statement-breakpoint
CREATE TRIGGER "billing_workspace" BEFORE INSERT ON "extra_usage_pauses" FOR EACH ROW EXECUTE FUNCTION "billing_workspace"();
--> statement-breakpoint
-- then
ALTER TABLE "billing_reversals" ADD COLUMN "workspace_id" uuid;
--> statement-breakpoint
CREATE TRIGGER "billing_workspace" BEFORE INSERT ON "billing_reversals" FOR EACH ROW EXECUTE FUNCTION "billing_workspace"();
--> statement-breakpoint
-- alone
CREATE INDEX CONCURRENTLY "credit_ledger_to_fill" ON "credit_ledger" ("created_at") WHERE "workspace_id" IS NULL;
--> statement-breakpoint
-- batch
WITH filling AS (SELECT b."user_id" AS key, w."id" AS workspace FROM "stripe_customers" b JOIN "workspaces" w ON w."personal_of" = b."user_id" WHERE b."workspace_id" IS NULL ORDER BY b."user_id" LIMIT 5000)
UPDATE "stripe_customers" b SET "workspace_id" = filling.workspace FROM filling WHERE b."user_id" = filling.key AND b."workspace_id" IS NULL;
--> statement-breakpoint
-- batch
WITH filling AS (SELECT b."user_id" AS key, w."id" AS workspace FROM "checkout_sessions" b JOIN "workspaces" w ON w."personal_of" = b."user_id" WHERE b."workspace_id" IS NULL ORDER BY b."user_id" LIMIT 5000)
UPDATE "checkout_sessions" b SET "workspace_id" = filling.workspace FROM filling WHERE b."user_id" = filling.key AND b."workspace_id" IS NULL;
--> statement-breakpoint
-- batch
WITH filling AS (SELECT b."id" AS key, w."id" AS workspace FROM "subscriptions" b JOIN "workspaces" w ON w."personal_of" = b."user_id" WHERE b."workspace_id" IS NULL ORDER BY b."id" LIMIT 5000)
UPDATE "subscriptions" b SET "workspace_id" = filling.workspace FROM filling WHERE b."id" = filling.key AND b."workspace_id" IS NULL;
--> statement-breakpoint
-- batch
WITH filling AS (SELECT b."session_id" AS key, w."id" AS workspace FROM "extra_usage_offers" b JOIN "workspaces" w ON w."personal_of" = b."user_id" WHERE b."workspace_id" IS NULL ORDER BY b."session_id" LIMIT 5000)
UPDATE "extra_usage_offers" b SET "workspace_id" = filling.workspace FROM filling WHERE b."session_id" = filling.key AND b."workspace_id" IS NULL;
--> statement-breakpoint
-- batch
WITH filling AS (SELECT b."id" AS key, w."id" AS workspace FROM "credit_ledger" b JOIN "workspaces" w ON w."personal_of" = b."user_id" WHERE b."workspace_id" IS NULL ORDER BY b."created_at" LIMIT 5000)
UPDATE "credit_ledger" b SET "workspace_id" = filling.workspace, "usage" = CASE WHEN b."kind" = 'grant' THEN NULL WHEN b."model" LIKE 'transcribe/%' THEN 'transcription'::"credit_usage" ELSE 'inference'::"credit_usage" END FROM filling WHERE b."id" = filling.key AND b."workspace_id" IS NULL;
--> statement-breakpoint
-- batch
WITH filling AS (SELECT b."event_id" AS key, w."id" AS workspace FROM "extra_usage_pauses" b JOIN "workspaces" w ON w."personal_of" = b."user_id" WHERE b."workspace_id" IS NULL ORDER BY b."event_id" LIMIT 5000)
UPDATE "extra_usage_pauses" b SET "workspace_id" = filling.workspace FROM filling WHERE b."event_id" = filling.key AND b."workspace_id" IS NULL;
--> statement-breakpoint
-- batch
WITH filling AS (SELECT b."invoice_id" AS key, w."id" AS workspace FROM "billing_reversals" b JOIN "workspaces" w ON w."personal_of" = b."user_id" WHERE b."workspace_id" IS NULL ORDER BY b."invoice_id" LIMIT 5000)
UPDATE "billing_reversals" b SET "workspace_id" = filling.workspace FROM filling WHERE b."invoice_id" = filling.key AND b."workspace_id" IS NULL;
--> statement-breakpoint
-- alone
DROP INDEX CONCURRENTLY IF EXISTS "credit_ledger_to_fill";
--> statement-breakpoint
-- alone
CREATE INDEX CONCURRENTLY "credit_ledger_workspace_period_idx" ON "credit_ledger" USING btree ("workspace_id","period_start");
--> statement-breakpoint
-- alone
CREATE INDEX CONCURRENTLY "extra_usage_pauses_workspace_idx" ON "extra_usage_pauses" USING btree ("workspace_id");
--> statement-breakpoint
-- alone
CREATE INDEX CONCURRENTLY "subscriptions_workspace_idx" ON "subscriptions" USING btree ("workspace_id","current_period_start");
--> statement-breakpoint
-- then
ALTER TABLE "stripe_customers" ADD CONSTRAINT "stripe_customers_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "checkout_sessions" ADD CONSTRAINT "checkout_sessions_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "subscriptions" ADD CONSTRAINT "subscriptions_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "extra_usage_offers" ADD CONSTRAINT "extra_usage_offers_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "credit_ledger" ADD CONSTRAINT "credit_ledger_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "extra_usage_pauses" ADD CONSTRAINT "extra_usage_pauses_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action NOT VALID;
--> statement-breakpoint
-- then
ALTER TABLE "billing_reversals" ADD CONSTRAINT "billing_reversals_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action NOT VALID;
--> statement-breakpoint
-- alone
ALTER TABLE "stripe_customers" VALIDATE CONSTRAINT "stripe_customers_workspace_id_workspaces_id_fk";
--> statement-breakpoint
-- alone
ALTER TABLE "checkout_sessions" VALIDATE CONSTRAINT "checkout_sessions_workspace_id_workspaces_id_fk";
--> statement-breakpoint
-- alone
ALTER TABLE "subscriptions" VALIDATE CONSTRAINT "subscriptions_workspace_id_workspaces_id_fk";
--> statement-breakpoint
-- alone
ALTER TABLE "extra_usage_offers" VALIDATE CONSTRAINT "extra_usage_offers_workspace_id_workspaces_id_fk";
--> statement-breakpoint
-- alone
ALTER TABLE "credit_ledger" VALIDATE CONSTRAINT "credit_ledger_workspace_id_workspaces_id_fk";
--> statement-breakpoint
-- alone
ALTER TABLE "extra_usage_pauses" VALIDATE CONSTRAINT "extra_usage_pauses_workspace_id_workspaces_id_fk";
--> statement-breakpoint
-- alone
ALTER TABLE "billing_reversals" VALIDATE CONSTRAINT "billing_reversals_workspace_id_workspaces_id_fk";
