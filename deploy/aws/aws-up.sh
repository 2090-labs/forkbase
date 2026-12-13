#!/bin/sh
# aws-up.sh: provision a dedicated Graviton host after packaging and testing the release.
#
# Verify the sending domain in SES or Resend. Store the SMTP password as an SSM SecureString.
#   export SMTP_USER=yourSesSmtpUsername SMTP_PASSWORD_PARAM=/forkbase/production/smtp-password
#   DOMAIN=forkbase.tech BUCKET=forkbase-saas-prod ALERT_EMAIL=you@example.com sh deploy/aws/aws-up.sh
#
# Optional env vars:
#   REGION=ap-south-1  TYPE=t4g.medium  DATA_GB=30  BUDGET=25  NO_EIP=0  AMI_ID=<override>  RELEASE_DIR=<path>
set -eu
: "${DOMAIN:?set DOMAIN (projects are <ref>.DOMAIN)}"
: "${BUCKET:?set BUCKET (S3 bucket name)}"
: "${ALERT_EMAIL:?set ALERT_EMAIL (budget alerts)}"
: "${SMTP_USER:?set SES SMTP username or resend}"
: "${SMTP_PASSWORD_PARAM:?set SSM SecureString parameter name}"
case "$SMTP_USER" in *[!a-zA-Z0-9]*) echo "invalid SMTP username" >&2; exit 1;; esac
case "$SMTP_PASSWORD_PARAM" in *[!a-zA-Z0-9/_.-]*) echo "invalid SSM parameter name" >&2; exit 1;; esac
command -v jq >/dev/null || { echo "install jq to verify AWS snapshot policies" >&2; exit 1; }
REGION=${REGION:-ap-south-1}
NAME=${NAME:-forkbase-saas-1}
TYPE=${TYPE:-t4g.medium}
DATA_GB=${DATA_GB:-30}
BUDGET=${BUDGET:-25}
NO_EIP=${NO_EIP:-0}
here=$(cd "$(dirname "$0")" && pwd)
out=${RELEASE_DIR:-$here/../../dist/linux-arm64}
(cd "$out" && shasum -a 256 -c SHA256SUMS)
release=$(shasum -a 256 "$out/SHA256SUMS" | cut -d ' ' -f1)
case "$DOMAIN$BUCKET$REGION" in *[!a-z0-9.-]*) echo "invalid domain, bucket or region" >&2; exit 1;; esac
a() { aws --region "$REGION" "$@"; }
say() { echo "== $*"; }
ACCOUNT=$(a sts get-caller-identity --query Account --output text)

if [ "$SMTP_USER" != resend ]; then
  say "SES production access and verified sender domain"
  a sesv2 get-account --query '[ProductionAccessEnabled,SendingEnabled]' --output json | jq -e '. == [true,true]' >/dev/null
  a sesv2 get-email-identity --email-identity "$DOMAIN" --query VerifiedForSendingStatus --output json | jq -e '. == true' >/dev/null
fi
mail_type=$(a ssm describe-parameters --parameter-filters "Key=Name,Option=Equals,Values=$SMTP_PASSWORD_PARAM" \
  --query 'Parameters[0].Type' --output text)
[ "$mail_type" = SecureString ] || { echo "SMTP password must be an existing SSM SecureString in $REGION" >&2; exit 1; }

say "bucket s3://$BUCKET"
if ! a s3api head-bucket --bucket "$BUCKET" 2>/dev/null; then
  if [ "$REGION" = us-east-1 ]; then
    a s3api create-bucket --bucket "$BUCKET" >/dev/null
  else
    a s3api create-bucket --bucket "$BUCKET" --create-bucket-configuration "LocationConstraint=$REGION" >/dev/null
  fi
fi
a s3api put-public-access-block --bucket "$BUCKET" --public-access-block-configuration \
  BlockPublicAcls=true,IgnorePublicAcls=true,BlockPublicPolicy=true,RestrictPublicBuckets=true
a s3api put-bucket-encryption --bucket "$BUCKET" --server-side-encryption-configuration \
  '{"Rules":[{"ApplyServerSideEncryptionByDefault":{"SSEAlgorithm":"AES256"}}]}'
a s3api put-bucket-lifecycle-configuration --bucket "$BUCKET" --lifecycle-configuration \
  '{"Rules":[{"ID":"unfinished-uploads","Status":"Enabled","Filter":{"Prefix":""},"AbortIncompleteMultipartUpload":{"DaysAfterInitiation":1}}]}'
for f in forkbase tenant.tar image.txt saas.toml forkbase-saas.service Caddyfile setup.sh verify.sh SHA256SUMS; do
  a s3 cp --only-show-errors "$out/$f" "s3://$BUCKET/releases/$release/$f"
done

say "role $NAME"
if ! a iam get-role --role-name "$NAME" >/dev/null 2>&1; then
  a iam create-role --role-name "$NAME" --assume-role-policy-document \
    '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"Service":"ec2.amazonaws.com"},"Action":"sts:AssumeRole"}]}' >/dev/null
  a iam attach-role-policy --role-name "$NAME" --policy-arn arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore
  a iam create-instance-profile --instance-profile-name "$NAME" >/dev/null
  a iam add-role-to-instance-profile --instance-profile-name "$NAME" --role-name "$NAME"
  sleep 2
fi
a iam put-role-policy --role-name "$NAME" --policy-name bucket --policy-document "{
  \"Version\": \"2012-10-17\",
  \"Statement\": [
    {\"Effect\": \"Allow\", \"Action\": [\"s3:GetObject\"], \"Resource\": \"arn:aws:s3:::$BUCKET/releases/*\"},
    {\"Effect\": \"Allow\", \"Action\": [\"s3:GetObject\", \"s3:PutObject\", \"s3:DeleteObject\"], \"Resource\": \"arn:aws:s3:::$BUCKET/archives/*\"},
    {\"Effect\": \"Allow\", \"Action\": [\"s3:ListBucket\"], \"Resource\": \"arn:aws:s3:::$BUCKET\"}
  ]
}"

say "security group (HTTPS from Cloudflare only)"
VPC=$(a ec2 describe-vpcs --filters Name=isDefault,Values=true --query 'Vpcs[0].VpcId' --output text)
SG=$(a ec2 describe-security-groups --filters "Name=group-name,Values=$NAME" "Name=vpc-id,Values=$VPC" \
  --query 'SecurityGroups[0].GroupId' --output text)
if [ "$SG" = None ] || [ -z "$SG" ]; then
  SG=$(a ec2 create-security-group --group-name "$NAME" --vpc-id "$VPC" \
    --description "Forkbase SaaS: HTTPS from Cloudflare only" --query GroupId --output text)
  if [ "$NO_EIP" = 0 ]; then
    v4=$(curl -fsS https://www.cloudflare.com/ips-v4)
    v6=$(curl -fsS https://www.cloudflare.com/ips-v6)
    [ -n "$v4" ] && [ -n "$v6" ] || exit 1
    for c in $v4; do
      a ec2 authorize-security-group-ingress --group-id "$SG" --protocol tcp --port 443 --cidr "$c" >/dev/null
    done
    for c in $v6; do
      a ec2 authorize-security-group-ingress --group-id "$SG" \
        --ip-permissions "IpProtocol=tcp,FromPort=443,ToPort=443,Ipv6Ranges=[{CidrIpv6=$c}]" >/dev/null
    done
  fi
fi

say "instance $NAME ($TYPE)"
ID=$(a ec2 describe-instances --filters "Name=tag:Name,Values=$NAME" "Name=instance-state-name,Values=pending,running,stopped" \
  --query 'Reservations[0].Instances[0].InstanceId' --output text)
if [ "$ID" = None ] || [ -z "$ID" ]; then
  AMI=${AMI_ID:-$(a ssm get-parameter --name /aws/service/canonical/ubuntu/server/24.04/stable/current/arm64/hvm/ebs-gp3/ami-id \
    --query Parameter.Value --output text)}
  ud=$(mktemp)
  { echo "#!/bin/sh"; echo "DOMAIN=$DOMAIN BUCKET=$BUCKET REGION=$REGION"; echo "SMTP_USER=$SMTP_USER SMTP_PASSWORD_PARAM=$SMTP_PASSWORD_PARAM";
    echo "RELEASE=$release"; echo "export DOMAIN BUCKET REGION SMTP_USER SMTP_PASSWORD_PARAM RELEASE";
    sed 1d "$out/setup.sh"; } > "$ud"
  ID=$(a ec2 run-instances --image-id "$AMI" --instance-type "$TYPE" --iam-instance-profile "Name=$NAME" \
    --security-group-ids "$SG" --user-data "file://$ud" \
    --metadata-options HttpTokens=required,HttpPutResponseHopLimit=1,HttpEndpoint=enabled \
    --block-device-mappings "[
      {\"DeviceName\":\"/dev/sda1\",\"Ebs\":{\"VolumeSize\":16,\"VolumeType\":\"gp3\",\"Encrypted\":true}},
      {\"DeviceName\":\"/dev/sdf\",\"Ebs\":{\"VolumeSize\":$DATA_GB,\"VolumeType\":\"gp3\",\"Encrypted\":true,\"DeleteOnTermination\":false}}]" \
    --tag-specifications "ResourceType=instance,Tags=[{Key=Name,Value=$NAME}]" \
    --query 'Instances[0].InstanceId' --output text)
  rm -f "$ud"
  a ec2 wait instance-running --instance-ids "$ID"
fi
DATA_VOL=$(a ec2 describe-instances --instance-ids "$ID" \
  --query "Reservations[0].Instances[0].BlockDeviceMappings[?DeviceName=='/dev/sdf'].Ebs.VolumeId" --output text)
[ -n "$DATA_VOL" ] && [ "$DATA_VOL" != None ] || { echo "missing /dev/sdf data volume on $ID" >&2; exit 1; }
a ec2 create-tags --resources "$DATA_VOL" --tags "Key=Name,Value=$NAME-data" Key=forkbase-snapshot,Value=daily

IP="none (Cloudflare Tunnel)"
if [ "$NO_EIP" = 0 ]; then
  say "Elastic IP"
  IP=$(a ec2 describe-addresses --filters "Name=tag:Name,Values=$NAME" --query 'Addresses[0].PublicIp' --output text)
  if [ "$IP" = None ] || [ -z "$IP" ]; then
    ALLOC=$(a ec2 allocate-address --domain vpc --tag-specifications "ResourceType=elastic-ip,Tags=[{Key=Name,Value=$NAME}]" \
      --query AllocationId --output text)
    a ec2 associate-address --instance-id "$ID" --allocation-id "$ALLOC" >/dev/null
    IP=$(a ec2 describe-addresses --allocation-ids "$ALLOC" --query 'Addresses[0].PublicIp' --output text)
  fi
fi

say "daily snapshots (7 kept)"
policies=$(a dlm get-lifecycle-policies --output json)
policy=$(printf '%s' "$policies" | jq -er '
  [.Policies[] | select(.Description == "forkbase-saas daily")] |
  if length > 1 then error("multiple Forkbase snapshot policies")
  elif length == 1 then .[0].PolicyId else "" end')
if [ -z "$policy" ]; then
  a dlm create-default-role --resource-type snapshot >/dev/null
  role=$(a iam get-role --role-name AWSDataLifecycleManagerDefaultRole --query Role.Arn --output text)
  policy=$(a dlm create-lifecycle-policy --description "forkbase-saas daily" --state ENABLED \
    --execution-role-arn "$role" --query PolicyId --output text \
    --policy-details '{"ResourceTypes":["VOLUME"],"TargetTags":[{"Key":"forkbase-snapshot","Value":"daily"}],
      "Schedules":[{"Name":"daily","CreateRule":{"Interval":24,"IntervalUnit":"HOURS","Times":["21:30"]},
      "RetainRule":{"Count":7},"CopyTags":true}]}')
fi
details=$(a dlm get-lifecycle-policy --policy-id "$policy" --output json)
printf '%s' "$details" | jq -e '
  .Policy | .State == "ENABLED" and
  (.PolicyDetails |
    (.ResourceTypes | index("VOLUME") != null) and
    any(.TargetTags[]; .Key == "forkbase-snapshot" and .Value == "daily") and
    any(.Schedules[]; .CreateRule.Interval == 24 and .CreateRule.IntervalUnit == "HOURS" and .RetainRule.Count == 7)
  )' >/dev/null || { echo "Snapshot policy $policy is disabled or misconfigured" >&2; exit 1; }
say "verified daily snapshot policy $policy for $DATA_VOL"

say "budget $BUDGET USD/month"
if ! a budgets describe-budget --account-id "$ACCOUNT" --budget-name "$NAME" >/dev/null 2>&1; then
  notify() {
    echo "{\"Notification\":{\"NotificationType\":\"$1\",\"ComparisonOperator\":\"GREATER_THAN\",\"Threshold\":$2,\"ThresholdType\":\"PERCENTAGE\"},\"Subscribers\":[{\"SubscriptionType\":\"EMAIL\",\"Address\":\"$ALERT_EMAIL\"}]}"
  }
  a budgets create-budget --account-id "$ACCOUNT" \
    --budget "{\"BudgetName\":\"$NAME\",\"BudgetLimit\":{\"Amount\":\"$BUDGET\",\"Unit\":\"USD\"},\"TimeUnit\":\"MONTHLY\",\"BudgetType\":\"COST\",
      \"CostTypes\":{\"IncludeCredit\":false,\"IncludeRefund\":false}}" \
    --notifications-with-subscribers "[$(notify ACTUAL 50),$(notify ACTUAL 80),$(notify FORECASTED 100)]" >/dev/null
fi

cat <<EOF

Done. Instance $ID at $IP
S3 release: s3://$BUCKET/releases/$release/
Next:
  1. Cloudflare DNS: A record "*" -> $IP (proxied), SSL/TLS: Full (strict)
  2. aws ssm start-session --region $REGION --target $ID
     Install Cloudflare origin cert to /etc/caddy/origin.pem + origin.key, then: sudo systemctl restart caddy
  3. Run sudo DOMAIN=$DOMAIN /usr/local/bin/forkbase-verify before opening traffic.
EOF
