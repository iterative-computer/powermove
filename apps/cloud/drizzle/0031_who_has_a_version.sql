CREATE TABLE "project_has" (
	"project_id" uuid NOT NULL,
	"user_id" text NOT NULL,
	"commit" text NOT NULL,
	"branch" uuid,
	"at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "project_has_project_id_user_id_pk" PRIMARY KEY("project_id","user_id")
);
--> statement-breakpoint
ALTER TABLE "project_has" ADD CONSTRAINT "project_has_project_id_projects_id_fk" FOREIGN KEY ("project_id") REFERENCES "public"."projects"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "project_has" ADD CONSTRAINT "project_has_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE cascade ON UPDATE no action;