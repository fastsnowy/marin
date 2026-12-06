/**
 * Types for the web globals marin plugins get beyond plain ES2023: timers, `fetch` and its
 * `Headers` / `Request` / `Response`, and `AbortController`. Add `"types": ["marin/globals"]`
 * to a plugin's tsconfig when it compiles without the DOM or Node types (which declare the same
 * names); `marin-plugin init` sets this up.
 */

export {};

type BodyInit = string | ArrayBuffer | ArrayBufferView | URLSearchParams;
type HeadersInit = Headers | Record<string, string> | ReadonlyArray<readonly [string, string]>;

declare global {
  function setTimeout<A extends unknown[]>(
    callback: (...args: A) => void,
    ms?: number,
    ...args: A
  ): number;
  function setInterval<A extends unknown[]>(
    callback: (...args: A) => void,
    ms?: number,
    ...args: A
  ): number;
  function clearTimeout(id: number | undefined): void;
  function clearInterval(id: number | undefined): void;
  function queueMicrotask(callback: () => void): void;

  interface Event {
    readonly type: string;
    readonly target: unknown;
  }
  interface EventTarget {
    addEventListener(type: string, listener: (event: Event) => void, options?: { once?: boolean }): void;
    removeEventListener(type: string, listener: (event: Event) => void): void;
    dispatchEvent(event: Event): boolean;
  }

  interface AbortSignal extends EventTarget {
    readonly aborted: boolean;
    readonly reason: unknown;
    onabort: ((event: Event) => void) | null;
    throwIfAborted(): void;
  }
  var AbortSignal: {
    readonly prototype: AbortSignal;
    abort(reason?: unknown): AbortSignal;
    /** A signal that aborts with a `TimeoutError` after `ms`. */
    timeout(ms: number): AbortSignal;
  };

  interface AbortController {
    readonly signal: AbortSignal;
    abort(reason?: unknown): void;
  }
  var AbortController: {
    readonly prototype: AbortController;
    new (): AbortController;
  };

  /** Header names are lower-cased; repeated headers read back joined with `", "`. */
  interface Headers extends Iterable<[string, string]> {
    append(name: string, value: string): void;
    set(name: string, value: string): void;
    delete(name: string): void;
    has(name: string): boolean;
    get(name: string): string | null;
    forEach(callback: (value: string, name: string, headers: Headers) => void, thisArg?: unknown): void;
    entries(): IterableIterator<[string, string]>;
    keys(): IterableIterator<string>;
    values(): IterableIterator<string>;
  }
  var Headers: {
    readonly prototype: Headers;
    new (init?: HeadersInit): Headers;
  };

  interface Body {
    readonly bodyUsed: boolean;
    bytes(): Promise<Uint8Array>;
    arrayBuffer(): Promise<ArrayBuffer>;
    text(): Promise<string>;
    json<T = unknown>(): Promise<T>;
  }

  interface RequestInit {
    method?: string;
    headers?: HeadersInit;
    body?: BodyInit | null;
    signal?: AbortSignal | null;
    /** How long the whole request may take (marin's default is 10 s, at most 60 s). */
    timeoutMs?: number;
  }

  interface Request extends Body {
    readonly url: string;
    readonly method: string;
    readonly headers: Headers;
    readonly signal: AbortSignal | null;
    clone(): Request;
  }
  var Request: {
    readonly prototype: Request;
    new (input: string | URL | Request, init?: RequestInit): Request;
  };

  interface ResponseInit {
    status?: number;
    statusText?: string;
    headers?: HeadersInit;
  }

  /** Redirects are not followed; bodies are read in full (16 MiB at most). */
  interface Response extends Body {
    readonly status: number;
    readonly statusText: string;
    readonly ok: boolean;
    readonly headers: Headers;
    readonly url: string;
    readonly redirected: boolean;
    clone(): Response;
  }
  var Response: {
    readonly prototype: Response;
    new (body?: BodyInit | null, init?: ResponseInit): Response;
    json(data: unknown, init?: ResponseInit): Response;
  };

  /** Needs the host in the manifest's `permissions.hosts`. */
  function fetch(input: string | URL | Request, init?: RequestInit): Promise<Response>;
}
