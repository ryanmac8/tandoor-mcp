"""CI setup for a fresh Tandoor: a superuser "testuser" with its own space and an API token.

Run inside the Tandoor container with `manage.py shell`; prints the token.
Current Tandoor no longer issues tokens from /api-token-auth/ (it redirects to the
login page), and a user without a space gets 403 from every API endpoint. The user is
also put in a household, which Tandoor needs for inventory locations and entries.
"""
import uuid
from datetime import timedelta
from django.contrib.auth import get_user_model
from django.utils import timezone
from django_scopes import scopes_disabled
from oauth2_provider.models import AccessToken
from cookbook.helper.permission_helper import create_space_for_user
from cookbook.models import UserSpace

with scopes_disabled():
    User = get_user_model()
    u, _ = User.objects.get_or_create(username="testuser")
    u.set_password("testpass123")
    u.is_superuser = True
    u.is_staff = True
    u.save()
    if not UserSpace.objects.filter(user=u).exists():
        create_space_for_user(u)
    try:
        from cookbook.models import Household
    except ImportError:  # Tandoor versions before households
        Household = None
    if Household is not None:
        for us in UserSpace.objects.filter(user=u, household__isnull=True):
            us.household = Household.objects.create(name="Test household", space=us.space)
            us.save()
    token = AccessToken.objects.create(
        user=u,
        token=f"tda_{str(uuid.uuid4()).replace('-', '_')}",
        expires=timezone.now() + timedelta(days=1),
        scope="read write",
    )
    print(token.token)
