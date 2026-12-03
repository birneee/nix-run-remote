# webserver-with-resources

A web server with its files: a local page from [site](site) and an image fetched by Nix.
Both are copied to the host with the server; the host needs no internet access.

```console
$ nrr alice@server ./examples/webserver-with-resources
```

It serves on port 8080 of the host until Ctrl-C; arguments after `--` go to `darkhttpd`, e.g. `-- --port 9000`.
