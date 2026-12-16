/// <reference types="vite/client" />

interface ImportMetaEnv {
  /** The service, when it is not `/api` on the page's own origin. */
  readonly VITE_API_URL?: string;
  /** The Graph API version Facebook's SDK is started with. */
  readonly VITE_FACEBOOK_SDK_VERSION?: string;
  /** TEST BUILDS ONLY: the test identity provider of front/scripts/with-stack.sh. */
  readonly VITE_TEST_IDP_URL?: string;
}
