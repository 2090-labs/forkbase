#!/bin/sh
# No account needed. Every AWS operation is served by a temporary stub.
set -eu
dir=$(mktemp -d)
trap 'rm -f "$dir"/aws "$dir"/*.out "$dir"/SHA256SUMS "$dir"/forkbase; rmdir "$dir"' EXIT
export RELEASE_DIR="$dir"
echo fixture > "$dir/forkbase"
(cd "$dir" && shasum -a 256 forkbase > SHA256SUMS)
cat > "$dir/aws" <<'MOCK'
#!/bin/sh
set -eu
shift 2
case "$1 $2" in
 'sts get-caller-identity') echo 123456789012;;
 'sesv2 get-account') [ "$MODE" != resend ] || exit 1; if [ "$MODE" = sandbox ]; then echo '[false,true]'; else echo '[true,true]'; fi;;
 'sesv2 get-email-identity') if [ "$MODE" = unverified ]; then echo false; else echo true; fi;;
 'ssm describe-parameters') if [ "$MODE" = wrongtype ]; then echo String; else echo SecureString; fi;;
 's3api '*|'s3 cp'|'iam put-role-policy'|'ec2 create-tags'|'budgets describe-budget') exit 0;;
 'iam get-role') echo arn:aws:iam::123456789012:role/service-role/AWSDataLifecycleManagerDefaultRole;;
 'ec2 describe-vpcs') echo vpc-test;;
 'ec2 describe-security-groups') echo sg-test;;
 'ec2 describe-instances')
   if [ "$3" = --instance-ids ]; then
     if [ "$MODE" = nodisk ]; then echo None; else echo vol-test; fi
   else echo i-test; fi;;
 'dlm get-lifecycle-policies')
   case "$MODE" in
      new|createfail) echo '{"Policies":[]}';;
      listingfail) exit 1;;
      *) echo '{"Policies":[{"Description":"forkbase-saas daily","PolicyId":"p-test"}]}';;
   esac;;
 'dlm create-default-role') exit 0;;
 'dlm create-lifecycle-policy') [ "$MODE" != createfail ] || exit 1; echo p-created;;
 'dlm get-lifecycle-policy')
    [ "$MODE" != readfail ] || exit 1
    state=ENABLED
    count=7
    [ "$MODE" != disabled ] || state=DISABLED
    [ "$MODE" != retention ] || count=2
    echo '{"Policy":{"State":"'"$state"'","PolicyDetails":{"ResourceTypes":["VOLUME"],"TargetTags":[{"Key":"forkbase-snapshot","Value":"daily"}],"Schedules":[{"CreateRule":{"Interval":24,"IntervalUnit":"HOURS"},"RetainRule":{"Count":'"$count"'}}]}}}';;
 *) echo "Unexpected simulated call $1 $2" >&2; exit 99;;
esac
MOCK
chmod 700 "$dir/aws"
export PATH="$dir:$PATH"
[ "$(command -v aws)" = "$dir/aws" ]
export DOMAIN=example.test BUCKET=fb-test ALERT_EMAIL=nobody@example.test SMTP_USER=sampleuser SMTP_PASSWORD_PARAM=/forkbase/production/smtp-password NO_EIP=1
for MODE in new existing sandbox unverified wrongtype nodisk listingfail createfail readfail disabled retention resend; do
 export MODE
 if [ "$MODE" = resend ]; then SMTP_USER=resend; fi
 if sh deploy/aws/aws-up.sh > "$dir/$MODE.out" 2>&1; then
   case "$MODE" in new|existing|resend) grep -q "verified daily snapshot" "$dir/$MODE.out"; echo "$MODE: verified";; *) echo "$MODE false success"; exit 1;; esac
 else
   case "$MODE" in new|existing|resend) cat "$dir/$MODE.out"; exit 1;; *) echo "$MODE: stopped";; esac
 fi
done
