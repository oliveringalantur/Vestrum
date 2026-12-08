#ifndef VESTRUM_LTC_SHIM_TOMCRYPT_H
#define VESTRUM_LTC_SHIM_TOMCRYPT_H
/* Minimal libtomcrypt-compatible surface used by SQLCipher's
 * SQLCIPHER_CRYPTO_LIBTOMCRYPT provider (libsqlite3-sys 0.35 bundled
 * sqlcipher amalgamation). Implemented in Rust by vestrum-core
 * (core/src/store/ltc.rs) so the encrypted store cross-compiles to
 * aarch64-linux-android with zero new crates. */
#include <stddef.h>

#define CRYPT_OK 0
#define CRYPT_ERROR 1
#define SCRYPT "vestrum-ltc-rust-1.0"

typedef struct {
  int started;
} prng_state;

typedef struct {
  int hash_idx;
  unsigned char key_block[128];
  unsigned long key_block_len;
  unsigned char *buf;
  unsigned long buf_len;
  unsigned long buf_cap;
} hmac_state;

typedef struct {
  int cipher_idx;
  unsigned char key[64];
  int key_len;
  unsigned char iv[16];
} symmetric_CBC;

typedef struct {
  const char *name;
  unsigned long hashsize;
} vltc_hash_desc;

typedef struct {
  const char *name;
  int block_length;
  int min_key_length;
  int max_key_length;
} vltc_cipher_desc;

typedef struct {
  const char *name;
  int id;
} vltc_prng_desc;

extern const vltc_hash_desc hash_descriptor[8];
extern const vltc_cipher_desc cipher_descriptor[8];
extern const vltc_prng_desc prng_descriptor[8];

extern const vltc_prng_desc fortuna_desc;
extern const vltc_cipher_desc rijndael_desc;
extern const vltc_hash_desc sha1_desc;
extern const vltc_hash_desc sha256_desc;
extern const vltc_hash_desc sha512_desc;

int register_prng(const vltc_prng_desc *prng);
int register_cipher(const vltc_cipher_desc *cipher);
int register_hash(const vltc_hash_desc *hash);
int find_prng(const char *name);
int find_cipher(const char *name);
int find_hash(const char *name);

int fortuna_start(prng_state *prng);
int fortuna_add_entropy(const void *data, unsigned long datalen, prng_state *prng);
int fortuna_ready(prng_state *prng);
int fortuna_read(unsigned char *out, unsigned long outlen, prng_state *prng);
int fortuna_done(prng_state *prng);

int hmac_init(hmac_state *hmac, int hash_idx, const unsigned char *key,
              unsigned long keylen);
int hmac_process(hmac_state *hmac, const unsigned char *in,
                 unsigned long inlen);
int hmac_done(hmac_state *hmac, unsigned char *out, unsigned long *outlen);

int pkcs_5_alg2(const unsigned char *password, unsigned long password_len,
                const unsigned char *salt, unsigned long salt_len,
                int iteration_count, int hash_idx, unsigned char *out,
                unsigned long *outlen);

int cbc_start(int cipher, const unsigned char *IV, const unsigned char *key,
              int keylen, int num_rounds, symmetric_CBC *cbc);
int cbc_encrypt(const unsigned char *in, unsigned char *out,
                unsigned long len, symmetric_CBC *cbc);
int cbc_decrypt(const unsigned char *in, unsigned char *out,
                unsigned long len, symmetric_CBC *cbc);
int cbc_done(symmetric_CBC *cbc);

#endif
