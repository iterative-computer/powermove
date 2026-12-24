CREATE TYPE "public"."storage_payment_state" AS ENUM('starting', 'open', 'paid', 'void');--> statement-breakpoint
ALTER TYPE "public"."credit_pool" ADD VALUE 'storage';--> statement-breakpoint
CREATE TABLE "storage_accounts" (
	"workspace_id" uuid PRIMARY KEY NOT NULL,
	"limit_bytes" bigint DEFAULT 0 NOT NULL,
	"limit_by" text,
	"metered_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE TABLE "storage_payments" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid() NOT NULL,
	"workspace_id" uuid NOT NULL,
	"user_id" text,
	"state" "storage_payment_state" DEFAULT 'starting' NOT NULL,
	"cents" integer NOT NULL,
	"total_cents" integer,
	"refunded_cents" integer DEFAULT 0 NOT NULL,
	"taken_cents" integer DEFAULT 0 NOT NULL,
	"dispute" text,
	"invoice_id" text,
	"url" text,
	"trouble" text,
	"tried_at" timestamp with time zone,
	"paid_at" timestamp with time zone,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "storage_payments_invoice_id_unique" UNIQUE("invoice_id")
);
--> statement-breakpoint
ALTER TABLE "subscriptions" ADD COLUMN "next_plan" text;--> statement-breakpoint
ALTER TABLE "storage_accounts" ADD CONSTRAINT "storage_accounts_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "storage_accounts" ADD CONSTRAINT "storage_accounts_limit_by_user_id_fk" FOREIGN KEY ("limit_by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "storage_payments" ADD CONSTRAINT "storage_payments_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "storage_payments" ADD CONSTRAINT "storage_payments_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
CREATE UNIQUE INDEX "storage_payments_under_way" ON "storage_payments" USING btree ("workspace_id") WHERE "storage_payments"."state" in ('starting', 'open');--> statement-breakpoint
CREATE INDEX "storage_payments_workspace_idx" ON "storage_payments" USING btree ("workspace_id");--> statement-breakpoint
-- alone
CREATE INDEX CONCURRENTLY "credit_ledger_storage_idx" ON "credit_ledger" USING btree ("workspace_id") WHERE "credit_ledger"."pool" = 'storage';