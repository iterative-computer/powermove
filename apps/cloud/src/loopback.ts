/** The only hosts a development base URL may name, so a provider's key never leaves this machine for anywhere else. */
const LOOPBACK = new Set(['localhost', '127.0.0.1', '[::1]']);
export const isLoopback = (url: URL): boolean => LOOPBACK.has(url.hostname);
