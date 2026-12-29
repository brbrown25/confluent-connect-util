# Generating Configurations

Generate a Terraform configuration interactively:

```bash
connect-util generate
```

The tool will guide you through:
1. Entering the connector name
2. Selecting the connector type (source or sink)
3. Choosing the connector (type to search)
4. Entering topics, for sinks
5. Choosing the input and output data formats, if the connector has them (Confluent Cloud only)

You can skip topics and formats. A skipped format uses the documented default if there is one.
Everything else that is left open becomes a placeholder.

The result is printed, or written to the file given with `--output`. Replace each `<REPLACE_WITH_...>`
placeholder, and add the credentials and other options your connector needs.

To see the options of a connector, with their types, defaults and valid values:

```bash
connect-util describe PostgresSink
```

## Generate Without Prompts

Name the connector with `--connector`, and nothing is asked. Use this in scripts:

```bash
connect-util generate \
  --name orders-sink \
  --connector PostgresSink \
  --topics orders,refunds \
  --input-format AVRO \
  --set connection.host=var.db_host \
  --set tasks.max=2 \
  --output orders-sink.tf
```

`--set` takes any documented option and rejects unknown names and invalid values. Values such as
`var.db_host` and `local.db_host` become Terraform references. Do not pass secrets this way: they end up in
your shell history and in the file.

Add `--standalone` to get a file that works by itself. It also has the provider requirement and a variable
for everything the connector refers to, and it takes secrets from sensitive variables instead of
placeholders.

An existing output file is only replaced with `--force`.

## What You Get

The tool generates Terraform configurations using direct `confluent_connector` resources:

```terraform
resource "confluent_connector" "my_connector" {
  status = var.status

  environment {
    id = var.environment_id
  }

  kafka_cluster {
    id = var.kafka_cluster.id
  }

  config_sensitive = {
    "aws.access.key.id" = "<REPLACE_WITH_ACTUAL_VALUE>"
    "aws.secret.access.key" = "<REPLACE_WITH_ACTUAL_VALUE>"
  }
  config_nonsensitive = {
    "connector.class" = "S3_SINK"
    name = "my-connector"
    "kafka.auth.mode" = "SERVICE_ACCOUNT"
    "kafka.service.account.id" = var.service_account_id
    topics = join(",", ["orders", "users"])
    "s3.bucket.name" = "<REPLACE_WITH_BUCKET_NAME>"
    "input.data.format" = "AVRO"
    "output.data.format" = "AVRO"
    "tasks.max" = "1"
    # ... other connector-specific configuration
  }

  lifecycle {
    ignore_changes = [
      config_nonsensitive["kafka.deployment.type"],
      # ... other attributes that Confluent Cloud manages
    ]
  }
}
```

Declare the `status`, `environment_id`, `kafka_cluster` and `service_account_id` variables yourself, or use
`--standalone`.
