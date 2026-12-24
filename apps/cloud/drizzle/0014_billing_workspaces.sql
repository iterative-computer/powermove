-- Requests keep running while this does. It takes the tables in the order they do (the ledger late, accounts and
-- workspaces last) and gives up before Postgres would break a deadlock by cancelling a request: then nothing has
-- changed, and it is run again.
SET LOCAL lock_timeout = '500ms';--> statement-breakpoint
CREATE TYPE "public"."credit_usage" AS ENUM('inference', 'transcription', 'storage', 'render');--> statement-breakpoint
ALTER TABLE "stripe_customers" ADD COLUMN "workspace_id" uuid;--> statement-breakpoint
ALTER TABLE "checkout_sessions" ADD COLUMN "workspace_id" uuid;--> statement-breakpoint
ALTER TABLE "subscriptions" ADD COLUMN "workspace_id" uuid;--> statement-breakpoint
ALTER TABLE "extra_usage_offers" ADD COLUMN "workspace_id" uuid;--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD COLUMN "workspace_id" uuid;--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD COLUMN "usage" "credit_usage";--> statement-breakpoint
ALTER TABLE "extra_usage_pauses" ADD COLUMN "workspace_id" uuid;--> statement-breakpoint
ALTER TABLE "billing_reversals" ADD COLUMN "workspace_id" uuid;--> statement-breakpoint
ALTER TABLE "billing_reversals" ADD CONSTRAINT "billing_reversals_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "checkout_sessions" ADD CONSTRAINT "checkout_sessions_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "credit_ledger" ADD CONSTRAINT "credit_ledger_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "extra_usage_offers" ADD CONSTRAINT "extra_usage_offers_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "extra_usage_pauses" ADD CONSTRAINT "extra_usage_pauses_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "stripe_customers" ADD CONSTRAINT "stripe_customers_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "subscriptions" ADD CONSTRAINT "subscriptions_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
CREATE INDEX "credit_ledger_workspace_period_idx" ON "credit_ledger" USING btree ("workspace_id","period_start");--> statement-breakpoint
CREATE INDEX "extra_usage_pauses_workspace_idx" ON "extra_usage_pauses" USING btree ("workspace_id");--> statement-breakpoint
CREATE INDEX "subscriptions_workspace_idx" ON "subscriptions" USING btree ("workspace_id","current_period_start");--> statement-breakpoint
CREATE FUNCTION "billing_workspace"() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
	IF NEW."workspace_id" IS NULL THEN
		SELECT "id" INTO NEW."workspace_id" FROM "workspaces" WHERE "personal_of" = NEW."user_id";
	END IF;
	RETURN NEW;
END;
$$;--> statement-breakpoint
CREATE FUNCTION "credit_usage"() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
	IF NEW."usage" IS NULL AND NEW."kind" <> 'grant' THEN
		NEW."usage" := CASE WHEN NEW."model" LIKE 'transcribe/%' THEN 'transcription' ELSE 'inference' END;
	END IF;
	RETURN NEW;
END;
$$;--> statement-breakpoint
CREATE TRIGGER "billing_workspace" BEFORE INSERT ON "stripe_customers" FOR EACH ROW EXECUTE FUNCTION "billing_workspace"();--> statement-breakpoint
CREATE TRIGGER "billing_workspace" BEFORE INSERT ON "subscriptions" FOR EACH ROW EXECUTE FUNCTION "billing_workspace"();--> statement-breakpoint
CREATE TRIGGER "billing_workspace" BEFORE INSERT ON "credit_ledger" FOR EACH ROW EXECUTE FUNCTION "billing_workspace"();--> statement-breakpoint
CREATE TRIGGER "billing_workspace" BEFORE INSERT ON "extra_usage_pauses" FOR EACH ROW EXECUTE FUNCTION "billing_workspace"();--> statement-breakpoint
CREATE TRIGGER "billing_workspace" BEFORE INSERT ON "extra_usage_offers" FOR EACH ROW EXECUTE FUNCTION "billing_workspace"();--> statement-breakpoint
CREATE TRIGGER "billing_workspace" BEFORE INSERT ON "billing_reversals" FOR EACH ROW EXECUTE FUNCTION "billing_workspace"();--> statement-breakpoint
CREATE TRIGGER "billing_workspace" BEFORE INSERT ON "checkout_sessions" FOR EACH ROW EXECUTE FUNCTION "billing_workspace"();--> statement-breakpoint
CREATE TRIGGER "credit_usage" BEFORE INSERT ON "credit_ledger" FOR EACH ROW EXECUTE FUNCTION "credit_usage"();--> statement-breakpoint
UPDATE "stripe_customers" b SET "workspace_id" = w."id" FROM "workspaces" w WHERE w."personal_of" = b."user_id" AND b."workspace_id" IS NULL;--> statement-breakpoint
UPDATE "subscriptions" b SET "workspace_id" = w."id" FROM "workspaces" w WHERE w."personal_of" = b."user_id" AND b."workspace_id" IS NULL;--> statement-breakpoint
UPDATE "extra_usage_pauses" b SET "workspace_id" = w."id" FROM "workspaces" w WHERE w."personal_of" = b."user_id" AND b."workspace_id" IS NULL;--> statement-breakpoint
UPDATE "extra_usage_offers" b SET "workspace_id" = w."id" FROM "workspaces" w WHERE w."personal_of" = b."user_id" AND b."workspace_id" IS NULL;--> statement-breakpoint
UPDATE "billing_reversals" b SET "workspace_id" = w."id" FROM "workspaces" w WHERE w."personal_of" = b."user_id" AND b."workspace_id" IS NULL;--> statement-breakpoint
UPDATE "checkout_sessions" b SET "workspace_id" = w."id" FROM "workspaces" w WHERE w."personal_of" = b."user_id" AND b."workspace_id" IS NULL;--> statement-breakpoint
UPDATE "credit_ledger" b SET "workspace_id" = w."id", "usage" = CASE WHEN b."kind" = 'grant' THEN NULL WHEN b."model" LIKE 'transcribe/%' THEN 'transcription'::"credit_usage" ELSE 'inference'::"credit_usage" END FROM "workspaces" w WHERE w."personal_of" = b."user_id" AND b."workspace_id" IS NULL;
