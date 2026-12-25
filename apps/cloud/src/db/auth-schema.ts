// PENDING(cli): generated CLI unavailable in the offline build environment;
// matches Better Auth 1.7 core tables and username plugin fields.
import { FACE_COLOURS, FACES, type Avatar } from '@powermove/registry/wire';
import { sql } from 'drizzle-orm';
import { boolean, check, customType, index, jsonb, pgTable, text, timestamp, uuid } from 'drizzle-orm/pg-core';
const time = (name: string) => timestamp(name, { withTimezone: true, mode: 'date' });
const bytes = customType<{ data: Uint8Array<ArrayBuffer> }>({ dataType: () => 'bytea', toDriver: (value) => Buffer.from(value) });
const oneOf = (names: readonly string[]) => sql.raw(`(array[${names.map((name) => `'${name}'`).join(', ')}])[1 + floor(random() * ${names.length})::int]`);
/** The database picks: once for every account, whoever makes it. */
const someFace = sql`jsonb_build_object('face', ${oneOf(FACES)}, 'colour', ${oneOf(FACE_COLOURS)})`;
export const user = pgTable('user', { id: text('id').primaryKey(), name: text('name').notNull(), email: text('email').notNull().unique(), emailVerified: boolean('email_verified').notNull().default(false), image: text('image'), createdAt: time('created_at').notNull().defaultNow(), updatedAt: time('updated_at').notNull().defaultNow(), username: text('username').unique(), displayUsername: text('display_username'), avatar: jsonb('avatar').$type<Avatar>().notNull().default(someFace) }, t => [check('user_avatar', sql`${t.avatar} ? 'photo' or ${t.avatar} ?& array['face', 'colour']`)]);
/* The photos people gave themselves, small enough to be kept here: one goes with its account, or when another avatar is
   chosen. `id`: what the avatar names it by, a new one each time. */
export const accountPhotos = pgTable('account_photos', { id: uuid('id').primaryKey(), userId: text('user_id').notNull().unique().references(() => user.id, { onDelete: 'cascade' }), png: bytes('png').notNull() });
export const session = pgTable('session', { id: text('id').primaryKey(), expiresAt: time('expires_at').notNull(), token: text('token').notNull().unique(), createdAt: time('created_at').notNull().defaultNow(), updatedAt: time('updated_at').notNull().defaultNow(), ipAddress: text('ip_address'), userAgent: text('user_agent'), userId: text('user_id').notNull().references(() => user.id, { onDelete: 'cascade' }) }, t => [index('session_user_idx').on(t.userId)]);
export const account = pgTable('account', { id: text('id').primaryKey(), accountId: text('account_id').notNull(), providerId: text('provider_id').notNull(), userId: text('user_id').notNull().references(() => user.id, { onDelete: 'cascade' }), accessToken: text('access_token'), refreshToken: text('refresh_token'), idToken: text('id_token'), accessTokenExpiresAt: time('access_token_expires_at'), refreshTokenExpiresAt: time('refresh_token_expires_at'), scope: text('scope'), password: text('password'), createdAt: time('created_at').notNull().defaultNow(), updatedAt: time('updated_at').notNull().defaultNow() }, t => [index('account_user_idx').on(t.userId)]);
export const verification = pgTable('verification', { id: text('id').primaryKey(), identifier: text('identifier').notNull(), value: text('value').notNull(), expiresAt: time('expires_at').notNull(), createdAt: time('created_at').notNull().defaultNow(), updatedAt: time('updated_at').notNull().defaultNow() }, t => [index('verification_identifier_idx').on(t.identifier)]);
