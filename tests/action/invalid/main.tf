resource "confluent_connector" "invalid" {
  environment {
    id = var.environment_id
  }

  config_sensitive = {}
  config_nonsensitive = {
    "connector.class"    = "DatagenSource"
    "name"               = "invalid"
    "kafka.topic"        = "orders"
    "output.data.format" = "AVRO"
    "quickstart"         = "ORDERS"
    "tasks.max"          = "many"
  }
}
