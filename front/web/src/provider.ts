// The one data provider: the Rust crate front/provider, compiled to WebAssembly. Every type
// here is generated from the Rust types (wasm-bindgen and tsify write ./wasm/*.d.ts); nothing
// about the data is declared in TypeScript.
import type { Provider, ProviderError } from "./wasm/family_todo_front";

export type {
  Family,
  FamilyPeople,
  Invitation,
  InvitationOffer,
  InvitationState,
  Joined,
  Member,
  ProviderError,
  Session,
  SessionUser,
  SignInConfig,
  SignInNonce,
  Todo,
  TodoList,
} from "./wasm/family_todo_front";

/** What the app uses of the provider: the generated class without its memory management. */
export type DataProvider = Omit<Provider, "free" | typeof Symbol.dispose>;

/**
 * Where the service is: VITE_API_URL at build time, else `/api` on the page's own origin (the
 * dev and preview servers, or the web server in front, pass it on to the Rust service).
 */
export function apiUrl(): string {
  return new URL(import.meta.env.VITE_API_URL ?? "/api", window.location.origin).href;
}

/** Loads the WebAssembly module and opens the provider. */
export async function openProvider(): Promise<DataProvider> {
  const wasm = await import("./wasm/family_todo_front");
  await wasm.default();
  return new wasm.Provider(apiUrl());
}

/**
 * What a call of the provider threw, as a ProviderError. The provider throws nothing else; a
 * fault of the module itself (a panic) gets the one text written here.
 */
export function providerError(thrown: unknown): ProviderError {
  if (typeof thrown === "object" && thrown !== null && "kind" in thrown && "message" in thrown) {
    return thrown as ProviderError;
  }
  return {
    kind: "Internal",
    message: "Something went wrong. Please try again.",
    retry_after_secs: undefined,
    detail: String(thrown),
  };
}
