resource "confluent_connector" "valid" {
  environment {
    id = var.environment_id
  }

  config_sensitive = {}
  config_nonsensitive = {
    "connector.class"    = "DatagenSource"
    "name"               = "valid"
    "kafka.topic"        = "orders"
    "output.data.format" = "AVRO"
    "quickstart"         = "ORDERS"
    "tasks.max"          = "1"
  }
}
