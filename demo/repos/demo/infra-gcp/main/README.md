# demo/infra-gcp

Google Cloud's example stack, the stack of the Google Cloud stand's config
(`demo/gcp.md`): `stack/` deploys the hello service on Cloud Run through its local module
`modules/run`, its image by digest, hello's migration as a Cloud Run job of
that image (`sh /migrate.sh`, given in the output's `migrate`), and the site service: its asset bundle's
files, passed into a static server's service on Cloud Run. The local stand's stack is `demo/infra`'s.
