/* The door to whoever has the machines. All that the rest knows of a provider is here; the real one's file is to be
   `provider.ts` beside this, made by `doorOf`. It keeps to this:

   - `start` is asked again with the same key when its answer was lost, and must not make a second machine. The machine gets
     the order in its environment, and nothing else of ours. `maxMinutes` and `deleteAfterSeconds` are set on every one, so
     that the provider ends it when we can't. `full`: it has none now, and made none.
   - `look`: `running` only once the machine itself runs, since its ticket counts from then. `gone` only when the provider says
     so of this machine: an error is thrown, never taken for an answer.
   - `end` may be asked of one that is gone.
   - Each answers or throws within half a minute.
   - `list` has every machine of this environment's account, whoever made it. */
export interface Order { /** For `Machine.Exchange`. */ ticket: string; /** Where our server is. */ origin: string }
export interface Door {
  start(ask: { key: string; image: string; order: Order; maxMinutes: number; deleteAfterSeconds: number }): Promise<{ id: string } | 'full'>;
  look(id: string): Promise<'starting' | 'running' | 'gone'>;
  end(id: string): Promise<void>;
  list(): Promise<{ id: string; key: string | null }[]>;
}
/** None yet but the tests': then nothing renders in the cloud. */
export const doorOf = (env: CloudflareBindings): Door | null => env.MACHINES ?? null;
