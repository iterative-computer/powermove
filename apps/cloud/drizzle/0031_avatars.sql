CREATE TABLE "account_photos" (
	"id" uuid PRIMARY KEY NOT NULL,
	"user_id" text NOT NULL,
	"png" "bytea" NOT NULL,
	CONSTRAINT "account_photos_user_id_unique" UNIQUE("user_id")
);
--> statement-breakpoint
ALTER TABLE "user" ADD COLUMN "avatar" jsonb DEFAULT jsonb_build_object('face', (array['dizzy', 'clover', 'cuppa', 'fizz', 'frill', 'pip', 'chime', 'fiddle', 'quill', 'torch', 'skip', 'crimp', 'flint', 'notch', 'prong', 'slink', 'curl', 'drift', 'plop', 'vault', 'flare', 'dawn', 'glint', 'nova', 'streak'])[1 + floor(random() * 25)::int], 'colour', (array['yellow', 'green', 'pink', 'red', 'blue', 'orange'])[1 + floor(random() * 6)::int]) NOT NULL;--> statement-breakpoint
ALTER TABLE "account_photos" ADD CONSTRAINT "account_photos_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "user" ADD CONSTRAINT "user_avatar" CHECK ("user"."avatar" ? 'photo' or "user"."avatar" ?& array['face', 'colour']);