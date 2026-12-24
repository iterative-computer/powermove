CREATE TYPE "public"."workspace_role" AS ENUM('owner', 'member');
--> statement-breakpoint
CREATE TABLE "workspace_members" (
	"workspace_id" uuid NOT NULL,
	"user_id" text NOT NULL,
	"role" "workspace_role" DEFAULT 'member' NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "workspace_members_workspace_id_user_id_pk" PRIMARY KEY("workspace_id","user_id")
);
--> statement-breakpoint
CREATE TABLE "workspaces" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid() NOT NULL,
	"name" text NOT NULL,
	"personal_of" text,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"deleted_at" timestamp with time zone,
	CONSTRAINT "workspaces_personal_of_unique" UNIQUE("personal_of")
);
--> statement-breakpoint
ALTER TABLE "workspace_members" ADD CONSTRAINT "workspace_members_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;
--> statement-breakpoint
CREATE INDEX "workspace_members_user_idx" ON "workspace_members" USING btree ("user_id");
--> statement-breakpoint
CREATE FUNCTION "personal_workspace"("account" text, "name" text, "email" text) RETURNS void LANGUAGE sql AS $$
	WITH made AS (
		INSERT INTO "workspaces" ("name", "personal_of")
		VALUES (coalesce(nullif(btrim("name"), ''), split_part("email", '@', 1)) || '''s Workspace', "account")
		ON CONFLICT ("personal_of") DO NOTHING RETURNING "id"
	)
	INSERT INTO "workspace_members" ("workspace_id", "user_id", "role") SELECT "id", "account", 'owner' FROM made;
$$;
--> statement-breakpoint
CREATE FUNCTION "user_personal_workspace"() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
	PERFORM "personal_workspace"(NEW."id", NEW."name", NEW."email");
	RETURN NULL;
END;
$$;
--> statement-breakpoint
-- then
ALTER TABLE "workspace_members" ADD CONSTRAINT "workspace_members_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE cascade ON UPDATE no action;
--> statement-breakpoint
ALTER TABLE "workspaces" ADD CONSTRAINT "workspaces_personal_of_user_id_fk" FOREIGN KEY ("personal_of") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;
--> statement-breakpoint
CREATE TRIGGER "user_personal_workspace" AFTER INSERT ON "user" FOR EACH ROW EXECUTE FUNCTION "user_personal_workspace"();
--> statement-breakpoint
-- batch
SELECT "personal_workspace"("id", "name", "email") FROM (SELECT u."id", u."name", u."email" FROM "user" u WHERE NOT EXISTS (SELECT 1 FROM "workspaces" w WHERE w."personal_of" = u."id") LIMIT 500) made_before;
