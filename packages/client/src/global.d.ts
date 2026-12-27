export {};

declare global {
  interface Navigator {
    readonly standalone?: boolean;
  }
}
