CREATE TABLE "project_branches" (
	"id" uuid PRIMARY KEY NOT NULL,
	"project_id" uuid NOT NULL,
	"name" text NOT NULL,
	"commit" text NOT NULL,
	"guest_commit" text,
	"made_by" text,
	"made_as" "push_role" NOT NULL,
	"made_at" timestamp with time zone DEFAULT now() NOT NULL,
	"removed_by" text,
	"removed_as" "push_role",
	"removed_at" timestamp with time zone
);
--> statement-breakpoint
CREATE TABLE "version_names" (
	"project_id" uuid NOT NULL,
	"commit" text NOT NULL,
	"name" text NOT NULL,
	"by" text,
	"role" "push_role" NOT NULL,
	"at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "version_names_project_id_commit_pk" PRIMARY KEY("project_id","commit")
);
--> statement-breakpoint
ALTER TABLE "project_branches" ADD CONSTRAINT "project_branches_project_id_projects_id_fk" FOREIGN KEY ("project_id") REFERENCES "public"."projects"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "project_branches" ADD CONSTRAINT "project_branches_made_by_user_id_fk" FOREIGN KEY ("made_by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "project_branches" ADD CONSTRAINT "project_branches_removed_by_user_id_fk" FOREIGN KEY ("removed_by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "version_names" ADD CONSTRAINT "version_names_project_id_projects_id_fk" FOREIGN KEY ("project_id") REFERENCES "public"."projects"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "version_names" ADD CONSTRAINT "version_names_by_user_id_fk" FOREIGN KEY ("by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "version_names" ADD CONSTRAINT "version_names_commit_fk" FOREIGN KEY ("project_id","commit") REFERENCES "public"."project_commits"("project_id","sha") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
CREATE UNIQUE INDEX "project_branches_name_unique" ON "project_branches" USING btree ("project_id",lower("name")) WHERE "project_branches"."removed_at" is null;--> statement-breakpoint
CREATE INDEX "project_branches_removed_idx" ON "project_branches" USING btree ("removed_at") WHERE "project_branches"."removed_at" is not null;