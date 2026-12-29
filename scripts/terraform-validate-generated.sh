#!/usr/bin/env bash
# Generates every Confluent Cloud connector and checks the result with `terraform validate`.
# Usage: scripts/terraform-validate-generated.sh <connect-util binary>
set -euo pipefail

bin=$(realpath "$1")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/all" "$work/standalone"

mapfile -t classes < <("$bin" list-plugins | sed -n 's/^ *Class: //p')
echo "Generating ${#classes[@]} connectors"
[[ ${#classes[@]} -gt 100 ]]

# Plain output refers to variables that the user declares, so declare them once for all connectors.
for class in "${classes[@]}"; do
  "$bin" generate --name "$class" --connector "$class" --output "$work/all/$class.tf"
done >/dev/null
cat > "$work/all/variables.tf" <<'TF'
terraform {
  required_providers {
    confluent = { source = "confluentinc/confluent" }
  }
}
variable "status" { type = string }
variable "environment_id" { type = string }
variable "service_account_id" { type = string }
variable "kafka_cluster" { type = object({ id = string }) }
TF

# One connector with secrets is enough to check the blocks that --standalone adds.
"$bin" generate --name standalone --connector S3_SINK --topics a,b --standalone \
  --output "$work/standalone/main.tf"

export TF_PLUGIN_CACHE_DIR="$work/plugins"
mkdir "$TF_PLUGIN_CACHE_DIR"
for dir in all standalone; do
  echo "== $dir"
  terraform -chdir="$work/$dir" init -backend=false -input=false >/dev/null
  terraform -chdir="$work/$dir" validate
done
