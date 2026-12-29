# Self-Managed Kafka Connect

Every command targets Confluent Cloud by default. Add `--platform oss` for connectors that run on your
own Connect workers. These use Java class names, different option names, and the JSON format of the
Connect REST API instead of Terraform:

```bash
connect-util list-plugins --platform oss
connect-util describe --platform oss io.confluent.connect.jdbc.JdbcSinkConnector
connect-util generate --platform oss --name my-sink --output my-sink.json
connect-util validate --platform oss my-sink.json
```

Connectors that are not in the catalog give a warning, and their framework settings and SMTs are still
checked. Many of the self-managed connectors in the catalog need a Confluent license.
