# Identity fixtures

Throwaway RSA 2048 certificates and keys (CN "Fixture 1..3"), used only by the
tests in `src/identity.rs`. The `-legacy` flag reproduces what the official
Mumble client stores (PBE-SHA1-3DES for keys, RC2-40 for certificates).

```sh
for i in 1 2 3; do
  openssl req -x509 -newkey rsa:2048 -nodes -keyout k$i.pem -out c$i.pem \
    -subj "/CN=Fixture $i" -days 36500
done
openssl pkcs12 -export -legacy -inkey k1.pem -in c1.pem -passout pass: \
  -out legacy-empty-password.p12
openssl pkcs12 -export -legacy -inkey k2.pem -in c2.pem -passout pass:secret \
  -out legacy-secret.p12
openssl pkcs12 -export -legacy -nokeys -in c3.pem -passout pass: \
  -out cert-only.p12
cat c1.pem c2.pem k1.pem > two-certs.pem
```

Made with OpenSSL 3.6.5.

`identity-0.1.0.pem` is an `identity.pem` as brabbel 0.1.0 wrote it (ECDSA
P-256, CN "brabbel user", certificate then PKCS#8 key). It was made with the
0.1.0 code: `Identity::generate("brabbel user")` from the `v0.1.0` tag, written
as `format!("{}{}", identity.cert_pem, identity.key_pem)` like 0.1.0's
`Store::load_or_create_identity`. Its SHA-256 fingerprint is
`c6c68155d392330714a8e3ad412a049b01c53e05bb3ca7ef4838b793503d9e6b`.
