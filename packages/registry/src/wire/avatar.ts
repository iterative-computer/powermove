import { z } from 'zod';
import { Uuid } from './common';

/* The one picture an account has, everywhere it is named: a drawn face in a colour, given to it at random when it is made,
   or a photo of the person's own. It changes only when they change it. */

/** The faces, drawn by the app: @winkfold/avatars 2.6.1, pack `bauhaus`. */
export const FACES = ['dizzy', 'clover', 'cuppa', 'fizz', 'frill', 'pip', 'chime', 'fiddle', 'quill', 'torch', 'skip', 'crimp', 'flint', 'notch', 'prong', 'slink', 'curl', 'drift', 'plop', 'vault', 'flare', 'dawn', 'glint', 'nova', 'streak'] as const;
/** What each may be drawn in, the six the pack is. */
export const FACE_COLOURS = ['yellow', 'green', 'pink', 'red', 'blue', 'orange'] as const;
export const Face = z.object({ face: z.enum(FACES), colour: z.enum(FACE_COLOURS) });
/** `photo`: at GET /v2/photos/:photo, which only who is signed in may ask for. A new photo has a new id, and the old one is
    gone; so is the photo of an account that closed. */
export const Avatar = z.union([Face, z.object({ photo: Uuid })]);
export type Avatar = z.infer<typeof Avatar>;

/** A person by the account's id, as the server names them. No `avatar`: the account is gone, and only its name is still
    written down; or this comes from before there were any. */
export const Someone = z.object({ id: z.string(), name: z.string(), avatar: Avatar.optional() });

/** The longest side of a photo, which is square, and its most bytes. */
export const PHOTO_LIMITS = { side: 256, bytes: 300 * 1024 } as const;
