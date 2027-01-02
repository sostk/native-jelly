/* `main` of the program that stays while the app is closed (pkg/nativejelly-connect). The rest of it
 * is rust-modules/src/port/connect.rs and what that names. */
extern void nj_connect_run(void) __attribute__((noreturn));

int main(void) { nj_connect_run(); }
